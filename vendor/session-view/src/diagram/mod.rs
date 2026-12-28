//! A diagram in a reply opens full size: the expand button on its card (beside the Code toggle), a
//! double-click on it, or Space while the pointer is over it grows the card out of its place in
//! the reply to fill the window over a scrim. There a mouse wheel, pinch, ⌘+ and ⌘− zoom it, two
//! fingers or a drag pan it, ⌘0 fits it again, and Esc, Space or a click outside shrinks it back into its
//! place. In the column a wide diagram shrinks only as far as `DIAGRAM_MIN_SCALE` (so its labels
//! stay readable) and past that scrolls sideways, as a wide table or code block does; this is
//! where it's read whole.

pub mod lightbox;
mod flowchart;

use std::cell::{Cell, RefCell};
use std::hash::{Hash, Hasher};
use std::rc::Rc;

use rune::{El, Icon, Key, KeyEvent, Tx, col, el, icon, row, text};
use rune_kit::{DiagramFrame, MarkdownStyle};
use rustc_hash::{FxHashMap, FxHashSet, FxHasher};

use crate::TimelineHost;
use crate::focus::FocusExt;
use crate::keymap::Bind;
use crate::palette::Pal;
use crate::style::{CODE, INSTANT, UI, readable};

pub use lightbox::view;

static EXPAND_ICON: Icon = Icon {
    name: "diagram-expand",
    view: 16.0,
    body: r#"<path d="M9.5 2.5H13.5V6.5M13.5 2.5L9 7M6.5 13.5H2.5V9.5M2.5 13.5L7 9" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

/// Points a scrolled diagram's cut edges fade over.
const SCROLL_FADE: f32 = 16.0;

/// A diagram as the reply last laid it out: where its card is (window points) and what draws
/// it again in the same shape.
#[derive(Clone)]
struct Seen {
    rect: [f32; 4],
    source: Rc<str>,
    style: Rc<MarkdownStyle>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Phase {
    /// Mounted over its card, the frame before it grows.
    Opening,
    Open,
    /// Flying back into its card; gone at `until` on the app clock.
    Closing { until: f64 },
}

struct Open {
    id: u64,
    seen: Seen,
    layout: Cell<Option<flowchart::Layout>>,
    phase: Phase,
    /// Times the fitted size.
    zoom: f32,
    /// Points from the centred place.
    pan: [f32; 2],
    gesture: Gesture,
}

/// The press under way on the open diagram, as Desktop's preview zoom has it
/// (`ui/src/components/image-zoom-machine.ts:10-19`, `PreviewZoomGesture`). Rune's drag reports
/// where its press began and whether it moved, so only the pan keeps state here.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Gesture {
    #[default]
    Idle,
    /// A drag pans it; `last` is where the pointer was at its last event.
    Panning { last: [f32; 2] },
}

/// The diagrams the timeline shows and the one open full size.
#[derive(Default)]
pub struct Diagrams {
    seen: FxHashMap<u64, Seen>,
    sources: Rc<FxHashSet<u64>>,
    source_generation: u64,
    hovered: Option<u64>,
    open: Option<Open>,
    /// What the last view fitted the open diagram to: its scale at zoom 1, the window and the
    /// card's size, in the zoomed shell's points.
    pub fit: Cell<lightbox::Fit>,
}

thread_local! {
    // Markdown frame callbacks have no host argument. Snapshot the selection once per view.
    static SOURCES: RefCell<Rc<FxHashSet<u64>>> = RefCell::default();
    static SOURCE_GENERATION: Cell<u64> = const { Cell::new(0) };
    /// The diagram open full size, whose card in the reply hides while it is.
    static SHOWN: Cell<Option<u64>> = const { Cell::new(None) };
}

/// Called at the top of each view, before the timeline builds.
pub fn prepare<S: TimelineHost>(s: &S) {
    s.diagrams().prepare();
    s.media_store().begin_frame();
}

/// The diagram currently open full size (for `Markdown::diagram_frame_key`).
pub fn shown_id() -> Option<u64> {
    SHOWN.get()
}

// Both renderer readiness and a Code/Diagram switch can change a memoized row's height.
pub(crate) fn render_version() -> u64 {
    rune_kit::mermaid::web_ready_generation().wrapping_add(SOURCE_GENERATION.get())
}

fn id_of(scope: &str, index: usize, source: &str) -> u64 {
    let mut h = FxHasher::default();
    (scope, index, source).hash(&mut h);
    h.finish()
}

impl Diagrams {
    fn prepare(&self) {
        SHOWN.set(self.open_id());
        SOURCES.with_borrow_mut(|sources| sources.clone_from(&self.sources));
        SOURCE_GENERATION.set(self.source_generation);
    }

    fn toggle_source(&mut self, id: u64) {
        let sources = Rc::make_mut(&mut self.sources);
        if !sources.remove(&id) {
            sources.insert(id);
            if self.hovered == Some(id) {
                self.hovered = None;
            }
        }
        self.source_generation = self.source_generation.wrapping_add(1);
    }

    pub fn is_open(&self) -> bool {
        self.open.is_some()
    }

    /// The id of the diagram currently open full size (reads through `Tracked<Diagrams>`).
    pub fn open_id(&self) -> Option<u64> {
        self.open.as_ref().map(|o| o.id)
    }

    /// The open diagram's id, when reply `body` has it: a row memo's version, so its card
    /// hides and comes back.
    pub fn hidden_in(&self, body: &str) -> Option<u64> {
        self.open.as_ref().filter(|o| body.contains(&*o.seen.source)).map(|o| o.id)
    }

    /// Whether `seen` holds at least one non-open diagram snapshot that [`Self::rest`] would drop.
    pub fn has_restable(&self) -> bool {
        let open_kept = self.open.as_ref().is_some_and(|o| self.seen.contains_key(&o.id));
        self.seen.len() > usize::from(open_kept)
    }

    /// Releases cached diagram snapshots; visible cards re-register on the next view pass.
    pub fn rest(&mut self) {
        let open_id = self.open.as_ref().map(|o| o.id);
        self.seen.retain(|id, _| open_id == Some(*id));
        if self.seen.capacity() > self.seen.len().saturating_mul(2).max(8) {
            self.seen.shrink_to_fit();
        }
    }

    /// Approximate heap bytes retained by cached diagram snapshots (`seen`) and any open lightbox.
    pub fn estimated_bytes(&self) -> usize {
        let mut seen_rc: FxHashSet<usize> = FxHashSet::default();
        let mut total = self
            .seen
            .capacity()
            .saturating_mul(std::mem::size_of::<u64>() + std::mem::size_of::<Seen>() + 1);
        let mut add_seen = |s: &Seen| {
            if seen_rc.insert(Rc::as_ptr(&s.source).cast::<()>().addr()) {
                total = total.saturating_add(s.source.len());
            }
            if seen_rc.insert(Rc::as_ptr(&s.style).addr()) {
                total = total.saturating_add(std::mem::size_of::<MarkdownStyle>());
            }
        };
        for s in self.seen.values() {
            add_seen(s);
        }
        if let Some(open) = &self.open {
            add_seen(&open.seen);
        }
        total
    }
}

/// Opens diagram `id` full size, from where the reply last laid it out. False when no card of
/// it has been laid out.
pub fn open<S: TimelineHost>(s: &mut S, id: u64, tx: &mut Tx) -> bool {
    let Some(seen) = s.diagrams().seen.get(&id).cloned() else { return false };
    tx.instant();
    let phase = if s.reduced_motion() { Phase::Open } else { Phase::Opening };
    s.diagrams_mut().open = Some(Open { id, seen, layout: Cell::new(None), phase, zoom: 1.0, pan: [0.0, 0.0], gesture: Gesture::Idle });
    true
}

/// Opens the diagram whose source is `source` (the storybook's and motion gate's way in).
pub fn open_source<S: TimelineHost>(s: &mut S, source: &str, tx: &mut Tx) -> bool {
    let id = s.diagrams().seen.iter().find(|(_, v)| v.source.trim() == source.trim()).map(|(id, _)| *id);
    id.is_some_and(|id| open(s, id, tx))
}

/// Shrinks the open diagram back into its card.
pub fn close<S: TimelineHost>(s: &mut S, tx: &mut Tx) {
    if s.reduced_motion() {
        if s.diagrams().open.is_some() {
            s.diagrams_mut().open = None;
            tx.instant();
        }
        return;
    }
    if let Some(left) = close_later(s) {
        tx.animated();
        tx.wake_after(std::time::Duration::from_secs_f64(left));
    }
}

/// [`close`] without a transaction (the modal's dismiss): the seconds until it lands, or
/// `None` when it was already on its way.
fn close_later<S: TimelineHost>(s: &mut S) -> Option<f64> {
    let left = f64::from(lightbox::flight(s).duration) * 1.6;
    let until = s.clock() + left;
    let seen_rect = s.diagrams().open.as_ref().and_then(|o| s.diagrams().seen.get(&o.id).map(|v| v.rect));
    let o = s.diagrams_mut().open.as_mut().filter(|o| !matches!(o.phase, Phase::Closing { .. }))?;
    if let Some(rect) = seen_rect {
        o.seen.rect = rect;
    }
    o.phase = Phase::Closing { until };
    o.gesture = Gesture::Idle;
    Some(left)
}

/// Drops the diagram that has flown back, once it has landed.
pub fn poll<S: TimelineHost>(s: &mut S, now: f64, tx: &mut Tx) -> bool {
    let Some(Open { phase: Phase::Closing { until }, .. }) = &s.diagrams().open else { return false };
    if now < *until {
        tx.wake_after(std::time::Duration::from_secs_f64(until - now));
        return false;
    }
    s.diagrams_mut().open = None;
    tx.instant();
    true
}

/// Space opens the diagram under the pointer; while one is open, Esc and Space close it and
/// ⌘+, ⌘− and ⌘0 zoom it rather than the app.
pub fn key<S: TimelineHost>(s: &mut S, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let space = matches!(&ev.key, Key::Text(t) if t == " ") && !(ev.mods.cmd || ev.mods.alt || ev.mods.ctrl);
    if s.diagrams().open.is_none() {
        return space && tx.focused().is_none() && s.diagrams().hovered.is_some_and(|id| open(s, id, tx));
    }
    match &ev.key {
        Key::Escape => close(s, tx),
        _ if space => close(s, tx),
        _ if Bind::ZoomIn.matches_tx(ev, tx) => lightbox::zoom_step(s, 1.25, tx),
        _ if Bind::ZoomOut.matches_tx(ev, tx) => lightbox::zoom_step(s, 0.8, tx),
        _ if Bind::ZoomReset.matches_tx(ev, tx) => lightbox::fit(s, tx),
        _ => return false,
    }
    true
}

/// A complete Mermaid fence can switch between its drawing and the original, selectable text.
pub fn frame<S: TimelineHost>(
    p: &Pal, card: El, d: &DiagramFrame<'_>, style: &Rc<MarkdownStyle>, scope: &str, offset: usize,
) -> El {
    // A live frame can show the last good lines. Wait for the full source before enabling actions.
    if d.open {
        return scroll(card);
    }
    let id = id_of(scope, offset + d.index, d.source);
    let show_code = SOURCES.with_borrow(|sources| sources.contains(&id));
    let body = if show_code {
        let lines = readable(p, text(d.source.to_owned()).font(CODE).color(p.text).selectable(true));
        el().w_full().radius(5.0).fill(p.code_bg).child(scroll(el().padding(12.0).child(lines)))
    } else {
        scroll(flowchart::card(d.source, style).unwrap_or(card))
            .on_double_press(move |s: &mut S, tx: &mut Tx| { open(s, id, tx); })
    };
    let label = if show_code { "Diagram" } else { "Code" };
    let toggle = el().key("diagram-toggle").h(25.0).px(8.0).radius(5.0).center()
        .focus_default(p).hover(p.hover).press(p.pressed).hover_motion(INSTANT, INSTANT)
        .role("button").label_static(label)
        .help(if show_code { "Show Mermaid diagram" } else { "Show Mermaid code" })
        .on_press(move |s: &mut S, tx: &mut Tx| {
            s.diagrams_mut().toggle_source(id);
            tx.instant();
        })
        .child(text(label).font(UI).color(p.accent));
    let header = row().w_full().items_center().gap(4.0).pl(8.0)
        .child(text("Mermaid").font(UI).color(p.muted).grow(1.0))
        .child(toggle)
        .child(button::<S>(p, id));
    let (source, style) = (Rc::<str>::from(d.source), style.clone());
    let body = el().w_full().opacity_motion(INSTANT).child(body)
        .opacity(if SHOWN.get() == Some(id) { 0.0 } else { 1.0 })
        .on_layout_tx(move |s: &mut S, rect, tx| {
            s.diagrams_mut().seen.insert(id, Seen { rect, source: source.clone(), style: style.clone() });
            tx.live_only();
        });
    let body = if show_code {
        body
    } else {
        body.on_hover_change(move |s: &mut S, on, tx| {
            if on {
                s.diagrams_mut().hovered = Some(id);
            } else if s.diagrams().hovered == Some(id) {
                s.diagrams_mut().hovered = None;
            }
            tx.live_only();
        })
    };
    col().w_full().gap(4.0).child(header).child(body)
}

fn scroll(card: El) -> El {
    el().key("diagram-scroll").w_full().scroll_x().scroll_edge_fade(SCROLL_FADE).child(card)
}

fn button<S: TimelineHost>(p: &Pal, id: u64) -> El {
        el().key("diagram-open")
            .size(25.0, 25.0)
            .radius(5.0)
            .center()
            .focus_default(p)
            .fill(p.bg_base)
            .border(0.5, p.border_muted)
            .hover(p.hover)
            .press(p.pressed)
            .hover_motion(INSTANT, INSTANT)
            .role("button")
            .label_static(opencode_i18n::t!("rune.diagram.openFullSize"))
            .help(opencode_i18n::t!("rune.diagram.openFullSize"))
            .on_press(move |s: &mut S, tx: &mut Tx| {
                open(s, id, tx);
            })
            .child(icon(&EXPAND_ICON, 13.0).color(p.icon_muted))
}
