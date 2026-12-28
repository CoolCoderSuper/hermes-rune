#[cfg(windows)]
mod browser;
mod composer;
mod deliveries;
mod messages;
mod questions;
pub use messages::MessageNav;
mod sidebar;
mod tasks;
pub use deliveries::deliveries;

#[cfg(windows)]
use browser::browser_sidebar;
#[cfg(windows)]
pub use browser::browser_window;
use composer::{composer, effort_picker, model_picker};
use sidebar::{history_menu, sidebar};

use std::sync::{Arc, OnceLock};

use rune::{
    Color, Cx, El, Icon, Pixels, ScrollSpec, SurfaceFit, TextStyle, Tx, col, el, icon, row, spacer,
    text, text_input,
};
use rune_kit::{ControlSize, Placement, Popover, Switch};
use rune_theme_opencode::icons as ic;
use session_view::{
    TimelineHost,
    images::{Strip, opens},
    palette::{Pal, pal},
};

use crate::app::prompts::{Permission, PromptKind};
use crate::app::{Conversation, Desktop, HistoryItem, HistoryMenu, Link, SidebarFlag, Turn};
use crate::chat_source::ChatSource;
use crate::model_options::Speed;

const CANVAS: Color = linear(0.006995, 0.008023, 0.009134); // #141618
const SIDEBAR: Color = linear(0.004777, 0.005605, 0.006512); // #0f1113
const PANEL: Color = linear(0.010960, 0.012983, 0.015209); // #1b1e21
const HOVER: Color = linear(0.019382, 0.023153, 0.026241); // #262a2d
const STROKE: Color = linear(0.027321, 0.031896, 0.035601); // #2e3235
const INK: Color = linear(0.846873, 0.871367, 0.822786); // #edf0ea
const MUTED: Color = linear(0.371238, 0.417885, 0.423268); // #a4adae
const QUIET: Color = linear(0.219526, 0.266356, 0.274677); // #818d8f
const ACCENT: Color = linear(0.181164, 0.610496, 0.462077); // #76cdb5
const ACCENT_SURFACE: Color = linear(0.010960, 0.035601, 0.029557); // #1b3530
const AMBER: Color = linear(0.938686, 0.552011, 0.194618); // #f8c47a
const DISCORD_INK: Color = linear(0.351533, 0.386429, 1.0); // #a0a7ff
const ON_ACCENT: Color = linear(0.005182, 0.022174, 0.015996); // #102922

pub const TITLEBAR_HEIGHT: f32 = 40.0;
pub const CHAT_COLUMN_WIDTH: f32 = 784.0;
const CHAT_SIDE_PADDING: f32 = 24.0;
pub const APP_ICON: &[u8] = include_bytes!("../assets/hermes-rune.png");

const fn linear(r: f32, g: f32, b: f32) -> Color {
    Color { r, g, b, a: 1.0 }
}

const BODY: TextStyle = TextStyle::new(13.0, 450.0).lh(19.0);
const STRONG: TextStyle = TextStyle::new(13.0, 630.0).lh(19.0);
const META: TextStyle = TextStyle::new(11.0, 500.0).lh(16.0).mono();
static PIN: Icon = Icon {
    name: "pin-chat",
    view: 16.0,
    body: r#"<path d="M6 2.5h5M7 2.5v4l-2.5 3h8L10 6.5v-4M8.5 9.5v4" fill="none" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
// Discord logo path from Simple Icons 11.15.0.
static DISCORD: Icon = Icon {
    name: "discord",
    view: 24.0,
    body: r#"<path fill="currentColor" d="
        M20.317 4.3698a19.7913 19.7913 0 00-4.8851-1.5152.0741.0741 0 00-.0785.0371
        c-.211.3753-.4447.8648-.6083 1.2495-1.8447-.2762-3.68-.2762-5.4868 0
        -.1636-.3933-.4058-.8742-.6177-1.2495a.077.077 0 00-.0785-.037 19.7363 19.7363 0 00-4.8852 1.515
        .0699.0699 0 00-.0321.0277C.5334 9.0458-.319 13.5799.0992 18.0578a.0824.0824 0 00.0312.0561
        c2.0528 1.5076 4.0413 2.4228 5.9929 3.0294a.0777.0777 0 00.0842-.0276
        c.4616-.6304.8731-1.2952 1.226-1.9942a.076.076 0 00-.0416-.1057
        c-.6528-.2476-1.2743-.5495-1.8722-.8923a.077.077 0 01-.0076-.1277
        c.1258-.0943.2517-.1923.3718-.2914a.0743.0743 0 01.0776-.0105
        c3.9278 1.7933 8.18 1.7933 12.0614 0a.0739.0739 0 01.0785.0095c.1202.099.246.1981.3728.2924
        a.077.077 0 01-.0066.1276 12.2986 12.2986 0 01-1.873.8914.0766.0766 0 00-.0407.1067
        c.3604.698.7719 1.3628 1.225 1.9932a.076.076 0 00.0842.0286
        c1.961-.6067 3.9495-1.5219 6.0023-3.0294a.077.077 0 00.0313-.0552
        c.5004-5.177-.8382-9.6739-3.5485-13.6604a.061.061 0 00-.0312-.0286z
        M8.02 15.3312c-1.1825 0-2.1569-1.0857-2.1569-2.419 0-1.3332.9555-2.4189 2.157-2.4189
        1.2108 0 2.1757 1.0952 2.1568 2.419 0 1.3332-.9555 2.4189-2.1569 2.4189z
        m7.9748 0c-1.1825 0-2.1569-1.0857-2.1569-2.419 0-1.3332.9554-2.4189 2.1569-2.4189
        1.2108 0 2.1757 1.0952 2.1568 2.419 0 1.3332-.946 2.4189-2.1568 2.4189Z"/>"#,
};
#[cfg(windows)]
static VAULT_KEY: Icon = Icon {
    name: "vault-key",
    view: 16.0,
    body: r#"<path d="M9.5 9a3.5 3.5 0 1 0-2.8-2L2 11.7V14h2.3L6 12.3V11h1.4L9.5 9Z" fill="none" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
#[cfg(windows)]
static PAGE_NOTE: Icon = Icon {
    name: "page-note",
    view: 16.0,
    body: r#"<path d="M2.5 2.5h11v8h-6l-3 3v-3h-2zM5 5.7h6M5 7.8h4" fill="none" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

fn decode_png(bytes: &[u8]) -> image::RgbaImage {
    image::load_from_memory_with_format(bytes, image::ImageFormat::Png)
        .expect("decode embedded Hermes artwork")
        .into_rgba8()
}

fn embedded_png(bytes: &[u8]) -> Pixels {
    let image = decode_png(bytes);
    Pixels::from_rgba(image.width(), image.height(), image.into_raw())
}

fn label(value: impl Into<String>, font: TextStyle, ink: Color) -> El {
    text(value.into()).font(font).color(ink)
}

fn glyph(shape: &'static Icon, size: f32, ink: Color) -> El {
    icon(shape, size).color(ink)
}

fn rule() -> El {
    el().h(1.0).w_full().fill(STROKE)
}
fn divider() -> El {
    el().w(1.0).h_full().fill(STROKE)
}

fn framed(element: El) -> El {
    element.radius(10.0).border(1.0, STROKE)
}

fn icon_button(key: &str, name: &str, shape: &'static Icon) -> El {
    el().key(key.to_owned())
        .role("button")
        .label(name.to_owned())
        .help(name.to_owned())
        .size(32.0, 32.0)
        .center()
        .radius(7.0)
        .hover_fill(HOVER)
        .child(glyph(shape, 17.0, MUTED))
}

fn button(key: &str, value: &str) -> El {
    row()
        .key(key.to_owned())
        .role("button")
        .h(32.0)
        .center()
        .px(11.0)
        .radius(7.0)
        .fill(HOVER)
        .hover_fill(STROKE)
        .child(label(value, STRONG, INK))
}

fn keyhint(key: &str) -> String {
    if cfg!(target_os = "macos") {
        format!("⌘{key}")
    } else {
        format!("Ctrl+{key}")
    }
}

pub fn view(s: &Desktop, cx: &mut Cx<Desktop>) -> El {
    session_view::scroller::set_device_scale(cx.env().scale);
    cx.focus_ring(1.0, 2.0, ACCENT);
    cx.caption_color(MUTED);
    let (width, height) = cx.window_size();
    let sidebar_width = if width < 760.0 { 200.0 } else { 249.0 };
    let mut palette = *pal(true);
    palette.bg_base = CANVAS;
    palette.bg_deep = SIDEBAR;
    palette.layer1 = PANEL;
    palette.layer2 = HOVER;
    palette.text = INK;
    palette.muted = MUTED;
    palette.faint = QUIET;
    palette.accent = ACCENT;
    palette.icon = INK;
    palette.icon_muted = MUTED;
    palette.hover = HOVER;
    palette.border = STROKE;
    palette.border_muted = QUIET.alpha(0.52);
    let mut overlays = Vec::new();
    if s.selection.picker {
        model_picker(s, &palette, width, height, &mut overlays);
    }
    if s.selection.effort_picker {
        effort_picker(s, &palette, width, height, &mut overlays);
    }
    if s.sidebar
        && let Some(menu) = &s.history.menu
        && let Some(item) = s.history.items.iter().find(|item| item.id == menu.id)
    {
        history_menu(item, menu, &palette, &mut overlays);
    }
    let workspace = row()
        .key("workspace")
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .children(s.sidebar.then(|| sidebar(s, sidebar_width, &palette)))
        .children(s.sidebar.then(divider));
    let available = width - if s.sidebar { sidebar_width } else { 0.0 };
    let chat = |workspace: El| {
        if !s.tasks.open || !matches!(s.conversation, Conversation::Chat(_)) {
            workspace.child(content(s, &palette))
        } else if available < 720.0 {
            workspace.child(tasks::sidebar(s, &palette, None))
        } else {
            workspace
                .child(content(s, &palette))
                .child(divider())
                .child(tasks::sidebar(
                    s,
                    &palette,
                    Some((available * 0.44).clamp(355., 640.)),
                ))
        }
    };
    #[cfg(windows)]
    let workspace = if s.browser.open && !s.browser.detached() && width < 850.0 {
        workspace.child(browser_sidebar(s, None))
    } else if s.browser.open && !s.browser.detached() {
        workspace
            .child(content(s, &palette))
            .child(divider())
            .child(browser_sidebar(s, Some((width * 0.39).clamp(330.0, 640.0))))
    } else {
        chat(workspace)
    };
    #[cfg(not(windows))]
    let workspace = chat(workspace);

    col()
        .key("desktop")
        .on_window_focus(Desktop::window_focus)
        .w_full()
        .h_full()
        .fill(CANVAS)
        .child(header(s, cx, sidebar_width))
        .child(rule())
        .child(workspace)
        .children(messages::tooltip(s))
        .children(overlays)
        .children(session_view::overlays(s, &palette, cx))
}

fn header(s: &Desktop, cx: &Cx<Desktop>, sidebar_width: f32) -> El {
    static ICON: OnceLock<Pixels> = OnceLock::new();
    let insets = cx.chrome_insets();
    let sidebar_label = if s.sidebar {
        "Hide sidebar"
    } else {
        "Show sidebar"
    };
    let brand = row()
        .h_full()
        .pl(insets.leading + 9.0)
        .pr(10.0)
        .gap(7.0)
        .center_y()
        .shrink_by(0.0)
        .child(
            icon_button("toggle-sidebar", sidebar_label, &ic::LAYOUT_LEFT)
                .on_press(|desktop: &mut Desktop| desktop.sidebar = !desktop.sidebar),
        )
        .child(
            el().size(19.0, 19.0)
                .pixels(ICON.get_or_init(|| embedded_png(APP_ICON))),
        )
        .child(label("Hermes", STRONG, INK))
        .children(
            (s.history.unread_count > 0 || s.history.unread_only).then(|| {
                let count = s.history.unread_count;
                let action = if s.history.unread_only {
                    "Show all chats"
                } else {
                    "Show unread chats"
                };
                let description = format!("{action} ({count} unread)");
                el().key("unread-count")
                    .role("button")
                    .on_press(Desktop::toggle_unread)
                    .hover_fill(INK)
                    .label(&description)
                    .help(description)
                    .min_w(20.0)
                    .h(20.0)
                    .px(5.0)
                    .center()
                    .radius(10.0)
                    .fill(AMBER)
                    .child(label(count.to_string(), META, CANVAS))
            }),
        );
    let title = row()
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .px(12.0)
        .gap(7.0)
        .center_y()
        .child(label(s.title(), STRONG, INK).shrink().min_w(0.0).truncate())
        .children(
            s.chat_source()
                .and_then(source_indicator)
                .map(|indicator| indicator.key("chat-source")),
        )
        .child(spacer())
        .children(matches!(s.conversation, Conversation::Chat(_)).then(|| tasks::toggle(s)))
        .children(matches!(s.conversation, Conversation::Chat(_)).then(|| {
            icon_button("open-find", "Find in conversation", &ic::MAGNIFYING_GLASS)
                .help(format!("Find in conversation ({})", keyhint("F")))
                .on_press(Desktop::open_find)
        }));
    #[cfg(windows)]
    let title = title.child(
        icon_button(
            "toggle-browser",
            if s.browser.detached() {
                "Focus browser window"
            } else if s.browser.open {
                "Hide browser"
            } else {
                "Open browser"
            },
            &ic::GLOBE,
        )
        .fill(if s.browser.open { HOVER } else { PANEL })
        .on_press(|desktop: &mut Desktop, tx: &mut Tx| {
            if !desktop.browser.detached() {
                desktop.tasks.open = false;
            }
            desktop.browser.toggle(tx)
        }),
    );
    row()
        .key("titlebar")
        .w_full()
        .h(TITLEBAR_HEIGHT.max(insets.height))
        .fill(PANEL)
        .pr(insets.trailing)
        .window_drag()
        .child(if s.sidebar {
            brand.w(sidebar_width)
        } else {
            brand
        })
        .child(divider())
        .child(title)
}

fn source_indicator(source: &ChatSource) -> Option<El> {
    if source.is_desktop() {
        return None;
    }
    if source.is_discord() {
        return Some(
            glyph(&DISCORD, 16.0, DISCORD_INK)
                .shrink_by(0.0)
                .role("image")
                .label("Discord")
                .help("Discord"),
        );
    }
    let guarded = source.confirm_send();
    Some(
        label(
            source.label(),
            TextStyle::new(10.5, 600.0).lh(15.0),
            if guarded { AMBER } else { MUTED },
        )
        .px(5.0)
        .py(1.0)
        .max_w(82.0)
        .shrink_by(0.0)
        .truncate()
        .radius(4.0)
        .fill(if guarded { AMBER.alpha(0.10) } else { PANEL }),
    )
}

fn find_bar(s: &Desktop) -> El {
    let find = &s.find;
    let count = if find.input.text.trim().is_empty() {
        String::new()
    } else if find.total == 0 {
        "No matches".to_owned()
    } else {
        format!("{} of {}", find.current + 1, find.total)
    };
    row()
        .key("find-bar")
        .w_full()
        .center_y()
        .gap(5.0)
        .px(13.0)
        .h(44.0)
        .fill(PANEL)
        .child(glyph(&ic::MAGNIFYING_GLASS, 15.0, MUTED))
        .child(
            text_input(&find.input, BODY)
                .key("find-thread")
                .label("Find in conversation")
                .placeholder("Find in conversation", MUTED)
                .color(INK)
                .grow(1.0)
                .min_w(0.0)
                .single_line()
                .caret(ACCENT, ACCENT.alpha(0.25))
                .on_edit(|app: &mut Desktop| &mut app.find.input)
                .on_input_change(Desktop::query_changed)
                .on_submit(|app: &mut Desktop, tx: &mut Tx| app.step_find(tx.mods().shift, tx)),
        )
        .child(label(count, META, MUTED))
        .child(
            icon_button("find-prev", "Previous match (Shift+Enter)", &ic::ARROW_LEFT)
                .on_press(|app: &mut Desktop, tx: &mut Tx| app.step_find(true, tx)),
        )
        .child(
            icon_button("find-next", "Next match (Enter)", &ic::ARROW_RIGHT)
                .on_press(|app: &mut Desktop, tx: &mut Tx| app.step_find(false, tx)),
        )
        .child(
            icon_button("find-close", "Close search (Esc)", &ic::CLOSE)
                .on_press(Desktop::close_find),
        )
}

fn content(s: &Desktop, palette: &Pal) -> El {
    let talk = match &s.conversation {
        Conversation::Chat(chat) => Some(&chat.talk),
        Conversation::Opening(_) => s.opening_talk.as_ref(),
        Conversation::Draft => None,
    };
    let body = if let Some(talk) = talk {
        col()
            .key("chat-timeline")
            .grow(1.0)
            .min_h(0.0)
            .w_full()
            .child(session_view::timeline_area(
                s,
                palette,
                &talk.session,
                Some(talk),
                Vec::new(),
                None,
            ))
            .children(messages::rail(s, talk))
    } else if matches!(s.conversation, Conversation::Opening(_)) {
        col()
            .grow(1.0)
            .w_full()
            .center()
            .child(label("Opening chat…", BODY, MUTED))
    } else {
        welcome()
    };
    col()
        .key("conversation")
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .h_full()
        .items_center()
        .children(s.draft_warning().map(|warning| label(warning, BODY, AMBER)))
        .children(s.find.open.then(|| find_bar(s)))
        .child(body)
        .child(
            col()
                .key("dock")
                .w_full()
                .max_w(CHAT_COLUMN_WIDTH + 2.0 * CHAT_SIDE_PADDING)
                .px(CHAT_SIDE_PADDING)
                .pb(20.0)
                .gap(9.0)
                .children(tasks::panel(s))
                .children(s.prompts.front().map(|prompt| match &prompt.kind {
                    PromptKind::Approval(permission) => approval(prompt.key, permission),
                    PromptKind::Clarify(form) => questions::card(prompt.key, form),
                }))
                .children(s.selection.confirmation.as_ref().map(|confirmation| {
                    framed(col().padding(12.0).gap(7.0).fill(PANEL))
                        .child(label(&confirmation.message, BODY, AMBER).wrap())
                        .child(
                            row()
                                .gap(7.0)
                                .child(
                                    button("confirm-model", "Change model")
                                        .on_press(Desktop::confirm_model),
                                )
                                .child(button("cancel-model", "Cancel").on_press(
                                    |app: &mut Desktop| app.selection.confirmation = None,
                                )),
                        )
                }))
                .children(s.send_confirmation.as_ref().map(|confirmation| {
                    let source = &confirmation.source;
                    let (message, send_label) = if source.is_known() {
                        let platform = source.label();
                        (
                            format!("Send this message to the {platform} chat?"),
                            format!("Send to {platform}"),
                        )
                    } else {
                        (
                            "Hermes hasn’t identified this chat’s source. Send anyway?".into(),
                            "Send anyway".into(),
                        )
                    };
                    framed(
                        col()
                            .key("send-confirmation")
                            .padding(12.0)
                            .gap(7.0)
                            .fill(PANEL),
                    )
                    .child(label(message, BODY, AMBER).wrap())
                    .child(
                        row()
                            .gap(7.0)
                            .child(
                                button("confirm-send", &send_label).on_press(Desktop::confirm_send),
                            )
                            .child(button("cancel-send", "Cancel").on_press(Desktop::cancel_send)),
                    )
                }))
                .children(match &s.link {
                    Link::Offline(error) => Some(notice(error, true)),
                    _ => s.error.as_deref().map(|error| notice(error, false)),
                })
                .child(composer(s)),
        )
}

fn welcome_art() -> Pixels {
    fn load(pixels: &Pixels) {
        let image = decode_png(include_bytes!("../assets/hermes-welcome.png"));
        pixels.set_gpu_only(image.width(), image.height(), image.into_raw());
    }

    let pixels = Pixels::new();
    load(&pixels);
    pixels.on_reload(load);
    pixels
}

#[test]
fn mermaid_card_toggles_selectable_source_independently() {
    use rune::{Env, Runtime};
    use session_view::{diagram, style};

    const SOURCE: &str = "flowchart LR\n  A[Start] --> B[End]";
    let mut rt = Runtime::new(
        Desktop::new(),
        |s: &Desktop, _| {
            diagram::prepare(s);
            let reply = format!("```mermaid\n{SOURCE}\n```\n\n").repeat(2);
            let p = pal(true);
            col().w(600.0).child(style::markdown_tinted::<Desktop>(
                &p, &reply, 1.0, false, p.text, 600.0,
            ))
        },
        (640.0, 900.0),
        Env::new(false, 1.0),
    );
    rt.frame(0.0);
    assert_eq!(rt.find_all_by_role("button", "Code").len(), 2);
    let (x, y) = rt.find("diagram-toggle").unwrap();
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.1);
    assert_eq!(rt.find_all_by_role("button", "Code").len(), 1);
    let toggle = rt.find_by_role("button", "Diagram").unwrap();
    let [left, top, _, _] = rt.elements().into_iter().find(|e| {
        e.text.as_deref().is_some_and(|t| t.trim_end() == SOURCE)
    }).expect("original source including indentation").rect;
    rt.pointer_down(left + 1.0, top + 8.0);
    rt.pointer_move(left + 60.0, top + 8.0);
    rt.pointer_up(left + 60.0, top + 8.0);
    assert!(rt.selected_text().is_some_and(|t| t.starts_with("flow")));

    let [x, y, w, h] = toggle.rect;
    rt.pointer_down(x + w / 2.0, y + h / 2.0);
    rt.pointer_up(x + w / 2.0, y + h / 2.0);
    rt.frame(0.2);
    assert_eq!(rt.find_all_by_role("button", "Code").len(), 2);
    assert!(rt.find("diagram-open").is_some());
}

#[test]
fn welcome_art_releases_cpu_pixels_and_reloads_after_eviction() {
    use rune::image::pixels::{Backing, ImageAtlas};

    let art = welcome_art();
    let original = art.to_rgba().unwrap();
    let mut atlas = ImageAtlas::default();
    atlas.set_backing(Backing::Gpu);
    let slot = atlas.place(&art, [400.0, 400.0]).unwrap();
    atlas.drain_page_uploads(slot.page, false, |_, _, _, _, _| {});
    assert!(art.to_rgba().is_none());

    for _ in 0..2 {
        atlas.invalidate();
        assert!(art.to_rgba().as_ref() == Some(&original));
        atlas.drain_page_uploads(slot.page, true, |_, _, _, _, _| {});
        assert!(art.to_rgba().is_none());
    }
}

fn welcome() -> El {
    static ART: OnceLock<Pixels> = OnceLock::new();
    let art = ART.get_or_init(welcome_art);
    col()
        .key("welcome")
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .center()
        .px(CHAT_SIDE_PADDING)
        .py(12.0)
        .child(
            el().grow(1.0)
                .min_h(0.0)
                .max_h(400.0)
                .w_full()
                .max_w(400.0)
                .pixels_fit(art, SurfaceFit::Fit)
                .opacity(0.18)
                .a11y_hidden(),
        )
}

fn notice(message: &str, reconnect: bool) -> El {
    let item = framed(
        row()
            .key("notice")
            .padding(10.0)
            .gap(9.0)
            .center_y()
            .fill(PANEL),
    )
    .child(glyph(&ic::CIRCLE_EXCLAMATION, 17.0, AMBER))
    .child(label(message, BODY, INK).grow(1.0).min_w(0.0).wrap());
    if reconnect {
        item.child(button("reconnect", "Reconnect").on_press(|s: &mut Desktop| s.connect()))
    } else {
        item.child(
            icon_button("dismiss-error", "Dismiss error", &ic::CLOSE)
                .on_press(|s: &mut Desktop| s.error = None),
        )
    }
}

fn approval(key: uuid::Uuid, request: &Permission) -> El {
    framed(col().key("approval").padding(12.0).gap(8.0).fill(PANEL))
        .child(
            row()
                .gap(8.0)
                .center_y()
                .child(glyph(&ic::CIRCLE_EXCLAMATION, 17.0, AMBER))
                .child(label("Permission requested", STRONG, AMBER)),
        )
        .child(label(&request.title, STRONG, INK).wrap())
        .children((!request.detail.is_empty()).then(|| {
            el().key("approval-scroll")
                .h(76.0)
                .w_full()
                .scroll(ScrollSpec::default())
                .child(label(&request.detail, META, MUTED).wrap())
        }))
        .child(
            col()
                .gap(5.0)
                .children(request.options.iter().map(|(id, name)| {
                    let choice = id.clone();
                    button(id, name).on_press(move |desktop: &mut Desktop| {
                        desktop.approve(key, Some(choice.clone()))
                    })
                }))
                .child(
                    button("cancel-permission", "Cancel request")
                        .on_press(move |desktop: &mut Desktop| desktop.approve(key, None)),
                ),
        )
}
