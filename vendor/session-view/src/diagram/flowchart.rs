//! Mobile's responsive flowchart policy, using Rune's native text measurement,
//! edge routing and hover targets. The original fence stays intact for copying,
//! searching and reflowing when the full-size viewer has more room.
use std::borrow::Cow;
use std::cell::Cell;

use rune::El;
use rune_kit::{
    MarkdownStyle,
    mermaid::{self, Drawing, FlowchartGeometry},
};

use super::lightbox::CARD_PAD;

// Mermaid 13 layered layout uses a 640 px turn breakpoint. Below it, try
// tighter gaps before turning a horizontal graph top-down.
const TURN_BELOW: f32 = 640.0;
const INSET: f32 = 2.0 * CARD_PAD + 2.0;
const MIN_SCALE: f32 = 0.85;

#[derive(Clone, Copy)]
pub(super) struct Layout {
    width: f32,
    natural: f32,
    tight: bool,
    turn_at: Option<usize>,
}

impl Layout {
    fn style(self, style: &MarkdownStyle) -> MarkdownStyle {
        let (node, rank) = if self.tight { (25.0, 37.5) } else { (50.0, 50.0) };
        let geometry = FlowchartGeometry::default().rect_min_size([152.0, 40.0]).node_spacing(node).rank_spacing(rank);
        style.clone().diagram_flowchart_geometry(geometry)
    }

    fn source(self, src: &str) -> Cow<'_, str> {
        let Some(at) = self.turn_at else { return Cow::Borrowed(src) };
        // Re-layout instead of rotating the ranks, which reverses sibling order.
        let mut vertical = src.to_owned();
        vertical.replace_range(at..at + 2, "TB");
        Cow::Owned(vertical)
    }

    fn measure(mut self, src: &str, style: &MarkdownStyle) -> Option<Self> {
        // Measure before Rune shrinks or rotates the drawing to fit its card.
        let drawing = mermaid::drawing(src, &self.style(style), f32::MAX)?;
        self.natural = drawing.size[0];
        Some(self)
    }

    fn fit(self, src: &str, style: &MarkdownStyle) -> Option<Self> {
        let source = self.source(src);
        let loose = self.measure(&source, style)?;
        if loose.natural + INSET > self.width
            && let Some(tight) = (Self { tight: true, ..self }).measure(&source, style)
            && tight.natural < loose.natural
        {
            return Some(tight);
        }
        Some(loose)
    }

    fn choose(src: &str, style: &MarkdownStyle, width: f32) -> Option<Self> {
        let horizontal = header(src)?;
        let base = Self { width, natural: 0.0, tight: false, turn_at: None };
        let declared = base.fit(src, style)?;
        if width < TURN_BELOW
            && declared.natural + INSET > width
            && let Some(at) = horizontal
            && let Some(down) = (Self { turn_at: Some(at), ..base }).fit(src, style)
            && down.natural < declared.natural
        {
            return Some(down);
        }
        Some(declared)
    }
}

/// A flowchart header and, for horizontal charts, the byte offset of its direction.
/// Skip front matter and Mermaid comments without matching words inside labels.
fn header(src: &str) -> Option<Option<usize>> {
    let mut directive = false;
    let mut lines = src.lines().filter_map(|line| {
        let mut line = line.trim();
        if directive || line.starts_with("%%{") {
            directive = true;
            line = line.split_once("}%%")?.1.trim();
            directive = false;
        }
        (!line.is_empty() && !line.starts_with("%%")).then_some(line)
    });
    let mut first = lines.next()?;
    if first == "---" {
        lines.find(|line| *line == "---")?;
        first = lines.next()?;
    }
    let mut words = first.split(|c: char| c.is_whitespace() || c == ';').filter(|s| !s.is_empty());
    match words.next()? {
        "graph" | "flowchart" => {}
        _ => return None,
    }
    let direction = words.next().filter(|d| matches!(*d, "LR" | "RL"));
    Some(direction.map(|d| d.as_ptr() as usize - src.as_ptr() as usize))
}

pub(super) fn card(src: &str, style: &MarkdownStyle) -> Option<El> {
    let width = style.diagram_paint().max_width;
    let layout = Layout::choose(src, style, width)?;
    // Reserve the readable width in the scroll child. This also keeps Rune
    // from making a second, different turn decision during final painting.
    let scale = MIN_SCALE.max(style.diagram_paint().min_scale);
    let style =
        layout.style(style).diagram_min_scale(scale).diagram_max_width(width.max(layout.natural * scale + INSET));
    mermaid::render(&layout.source(src), &style)
}

pub(super) fn preview(src: &str, style: &MarkdownStyle, width: f32, cache: &Cell<Option<Layout>>) -> Option<Drawing> {
    // The open viewer owns one immutable source and style. Pan/zoom frames
    // reuse its choice, while a resize can restore the declared direction.
    let layout = match cache.get() {
        Some(layout) if layout.width == width => layout,
        _ => {
            let layout = Layout::choose(src, style, width)?;
            cache.set(Some(layout));
            layout
        }
    };
    mermaid::drawing(&layout.source(src), &layout.style(style), f32::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TICKET: &str = "flowchart LR\n A[Open ticket] --> B{Ready?}\n B -->|Yes| C[Complete]\n B -->|No| D[Review]";

    // Check the actual positions of the labels in Rune's vector output.
    fn point(svg: &str, label: &str) -> [f32; 2] {
        let line = svg.lines().find(|line| line.ends_with(&format!(">{label}</text>"))).unwrap();
        let coordinate =
            |axis: &str| line.split_once(axis).unwrap().1.split_once('"').unwrap().0.parse::<f32>().unwrap();
        [coordinate(" x=\""), coordinate(" y=\"")]
    }

    #[test]
    fn narrow_chart_preserves_branch_order_and_wide_preview_restores_direction() {
        let style = MarkdownStyle::neutral(true);
        let cache = Cell::new(None);
        let render = |width| preview(TICKET, &style, width, &cache).unwrap().to_svg();
        let narrow = render(334.0);
        assert!(point(&narrow, "Open ticket")[1] < point(&narrow, "Ready?")[1]);
        assert!(point(&narrow, "Yes")[0] < point(&narrow, "No")[0]);
        assert!(point(&narrow, "Complete")[0] < point(&narrow, "Review")[0]);
        assert_eq!(render(334.0), narrow);
        let wide = render(920.0);
        assert!(point(&wide, "Open ticket")[0] < point(&wide, "Ready?")[0]);
        assert!(point(&wide, "Complete")[1] < point(&wide, "Review")[1]);
        assert_eq!(render(334.0), narrow);
    }

    #[test]
    fn tight_spacing_precedes_turning_and_wide_graphs_can_scroll() {
        let style = MarkdownStyle::neutral(false);
        let loose = Layout::choose(TICKET, &style, 920.0).unwrap();
        assert!(!loose.tight);
        let tight = Layout::choose(TICKET, &style, loose.natural + INSET - 1.0).unwrap();
        assert!(tight.tight && tight.natural < loose.natural);
        assert_eq!(tight.source(TICKET), TICKET);
        let chain = "graph RL; A --> B --> C --> D --> E --> F";
        let wide = Layout::choose(chain, &style, TURN_BELOW).unwrap();
        assert!(wide.natural > TURN_BELOW);
        assert_eq!(wide.source(chain), chain);
        let small = Layout::choose(chain, &style, 334.0).unwrap();
        assert!(small.source(chain).starts_with("graph TB;"));
        assert!(card(chain, &style.diagram_max_width(334.0)).is_some());
    }

    #[test]
    fn direction_change_is_limited_to_the_flowchart_header() {
        let src = "---\ntitle: Équipe LR\n---\n%% graph LR\n%%{init:\n{}}%% flowchart  LR; A[LR] --> B";
        let at = header(src).unwrap().unwrap();
        let layout = Layout { width: 320.0, natural: 0.0, tight: false, turn_at: Some(at) };
        assert_eq!(layout.source(src), src.replace("flowchart  LR", "flowchart  TB"));
        assert_eq!(header("graph BT\n A --> B"), Some(None));
        assert_eq!(header("flowchart TD\n A[graph LR]"), Some(None));
        assert_eq!(header("sequenceDiagram\nAlice->>Bob: graph LR"), None);
        assert_eq!(header("%% graph LR"), None);
    }
}
