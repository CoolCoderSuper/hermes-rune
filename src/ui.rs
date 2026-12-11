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

use crate::app::{
    Conversation, Desktop, HistoryItem, HistoryMenu, Link, Permission, SidebarFlag, Turn,
};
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

fn embedded_png(bytes: &[u8]) -> Pixels {
    let image = image::load_from_memory_with_format(bytes, image::ImageFormat::Png)
        .expect("decode embedded Hermes artwork")
        .into_rgba8();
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
    if s.model_picker {
        model_picker(s, &palette, width, height, &mut overlays);
    }
    if s.effort_picker {
        effort_picker(s, &palette, width, height, &mut overlays);
    }
    if s.sidebar
        && let Some(menu) = &s.history_menu
        && let Some(item) = s.history.iter().find(|item| item.id == menu.id)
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
    #[cfg(windows)]
    let workspace = if s.browser.open && !s.browser.detached() && width < 850.0 {
        workspace.child(browser_sidebar(s, None))
    } else if s.browser.open && !s.browser.detached() {
        workspace
            .child(content(s, &palette))
            .child(divider())
            .child(browser_sidebar(s, Some((width * 0.39).clamp(330.0, 640.0))))
    } else {
        workspace.child(content(s, &palette))
    };
    #[cfg(not(windows))]
    let workspace = workspace.child(content(s, &palette));

    col()
        .key("desktop")
        .on_window_focus(Desktop::window_focus)
        .w_full()
        .h_full()
        .fill(CANVAS)
        .child(header(s, cx, sidebar_width))
        .child(rule())
        .child(workspace)
        .children(overlays)
        .children(session_view::overlays(s, &palette, cx))
}

fn sidebar(s: &Desktop, width: f32, palette: &Pal) -> El {
    let search = s.search.text.trim().to_lowercase();
    let matches = |title: &str| search.is_empty() || title.to_lowercase().contains(&search);
    let loading = s.history_loading;
    let more = s.history_cursor.is_some();
    let sessions = s
        .history
        .iter()
        .filter(|item| (!s.unread_only || item.unread) && matches(&item.title));
    let mut list = col()
        .key(if s.history.is_empty() {
            "history-empty"
        } else {
            "history-rows"
        })
        .w_full()
        .shrink_by(0.0)
        .gap(3.0);
    let new_draft =
        !s.unread_only && s.active_session_id().is_some() && s.has_draft("") && matches("New chat");
    if new_draft {
        list = list.child(
            row()
                .key("resume-draft")
                .role("button")
                .label("Resume new chat draft")
                .h(36.0)
                .center_y()
                .gap(7.0)
                .px(9.0)
                .radius(6.0)
                .hover_fill(PANEL)
                .child(glyph(&ic::COMMENT, 15.0, ACCENT))
                .child(label("New chat", BODY, INK).grow(1.0))
                .child(label("Draft", META, ACCENT))
                .on_press(Desktop::new_chat),
        );
    }
    if !new_draft && sessions.clone().next().is_none() {
        let message = if loading {
            "Loading chats…"
        } else if !search.is_empty() {
            "No matching chats"
        } else if matches!(s.link, Link::Offline(_)) {
            "History unavailable"
        } else if s.unread_only {
            "No unread chats"
        } else {
            "No recent chats"
        };
        list = list.child(label(message, BODY, QUIET).px(9.0).py(10.0));
    }
    let mut previous_pinned = false;
    for item in sessions {
        if previous_pinned && !item.pinned {
            list = list.child(
                el().key("pinned-history-divider")
                    .px(9.0)
                    .py(5.0)
                    .child(rule()),
            );
        }
        previous_pinned = item.pinned;
        let id = item.id.as_str();
        let title = item.title.as_str();
        let draft = s.has_draft(id);
        let active = s.active_session_id() == Some(id);
        let mut title_with_status = title.to_owned();
        if !item.source.is_desktop() {
            title_with_status.push_str(" · ");
            title_with_status.push_str(&item.source.label());
        }
        for (shown, status) in [
            (item.pinned, "Pinned"),
            (item.running, "Running"),
            (item.unread, "Unread"),
            (draft, "Draft"),
        ] {
            if shown {
                title_with_status.push_str(" · ");
                title_with_status.push_str(status);
            }
        }
        let open_id = id.to_owned();
        let context_id = id.to_owned();
        let menu_id = id.to_owned();
        let menu_selected = s
            .history_menu
            .as_ref()
            .is_some_and(|menu| menu.id == id && menu.pointer.is_none());
        list =
            list.child(
                row()
                    .h(36.0)
                    .w_full()
                    .pr(4.0)
                    .center_y()
                    .radius(7.0)
                    .fill(if active { ACCENT_SURFACE } else { SIDEBAR })
                    .hover_fill(HOVER)
                    .hover_group_pointer()
                    .on_secondary_press(move |app: &mut Desktop, pointer, _| {
                        app.history_menu = Some(HistoryMenu {
                            id: context_id.clone(),
                            pointer: Some(pointer),
                        });
                    })
                    .child(
                        row()
                            .key(format!("history-{id}"))
                            .role("button")
                            .label(title_with_status.clone())
                            .help(title_with_status)
                            .grow(1.0)
                            .min_w(0.0)
                            .h_full()
                            .pl(9.0)
                            .pr(4.0)
                            .gap(7.0)
                            .center_y()
                            .on_press(move |app: &mut Desktop| app.select(&open_id))
                            .children(item.running.then(|| {
                                el().key(format!("history-running-{id}"))
                                    .size(15.0, 15.0)
                                    .shrink_by(0.0)
                                    .center()
                                    .a11y_hidden()
                                    .child(
                                        el().size(12.0, 12.0)
                                            .radius(6.0)
                                            .border(1.5, ACCENT)
                                            .center()
                                            .child(el().size(4.0, 4.0).radius(2.0).fill(ACCENT)),
                                    )
                            }))
                            .children((!item.running || item.pinned).then(|| {
                                glyph(
                                    if item.pinned { &PIN } else { &ic::COMMENT },
                                    15.0,
                                    if active || item.pinned { ACCENT } else { QUIET },
                                )
                            }))
                            .child(
                                label(
                                    title,
                                    if item.unread { STRONG } else { BODY },
                                    if active || item.unread { INK } else { MUTED },
                                )
                                .key(format!("history-title-{id}"))
                                .grow(1.0)
                                .min_w(0.0)
                                .truncate(),
                            )
                            .children(draft.then(|| label("Draft", META, ACCENT).shrink_by(0.0)))
                            .children(source_indicator(&item.source).map(|indicator| {
                                indicator.key(format!("history-source-{id}")).a11y_hidden()
                            }))
                            .children(item.unread.then(|| {
                                el().size(6.0, 6.0).shrink_by(0.0).radius(3.0).fill(AMBER)
                            })),
                    )
                    .child(
                        el().key(format!("history-menu-{id}"))
                            .role("button")
                            .label(format!("Chat actions for {title}"))
                            .help("Chat actions")
                            .size(25.0, 27.0)
                            .shrink_by(0.0)
                            .center()
                            .radius(5.0)
                            .fill(if menu_selected {
                                STROKE
                            } else {
                                Color::TRANSPARENT
                            })
                            .hover_fill(STROKE)
                            .group_opacity(if menu_selected { 1.0 } else { 0.0 }, 1.0)
                            .child(glyph(&ic::OUTLINE_DOTS, 15.0, QUIET))
                            .on_press(move |app: &mut Desktop| {
                                app.history_menu =
                                    (!app.history_menu.as_ref().is_some_and(|menu| {
                                        menu.id == menu_id && menu.pointer.is_none()
                                    }))
                                    .then(|| HistoryMenu {
                                        id: menu_id.clone(),
                                        pointer: None,
                                    });
                            }),
                    ),
            );
    }
    if more {
        list = list.child(
            col().pt(5.0).pb(10.0).child(
                button(
                    "more-history",
                    if loading { "Loading…" } else { "Load more" },
                )
                .on_press(|desktop: &mut Desktop| desktop.history(true)),
            ),
        );
    }

    col()
        .key("sidebar")
        .w(width)
        .shrink_by(0.0)
        .h_full()
        .min_h(0.0)
        .fill(SIDEBAR)
        .child(
            row()
                .key("history-toolbar")
                .role("toolbar")
                .label("Chat history")
                .h(48.0)
                .px(10.0)
                .gap(3.0)
                .center_y()
                .child(
                    row()
                        .grow(1.0)
                        .min_w(0.0)
                        .center_y()
                        .h(32.0)
                        .px(6.0)
                        .gap(7.0)
                        .radius(6.0)
                        .hover_fill(PANEL)
                        .on_press(|_: &mut Desktop, tx: &mut Tx| {
                            tx.focus("history-search", false);
                        })
                        .child(glyph(&ic::MAGNIFYING_GLASS, 15.0, QUIET))
                        .child(
                            text_input(&s.search, BODY)
                                .key("history-search")
                                .label("Find a chat")
                                .help(format!("Find a chat ({})", keyhint("K")))
                                .placeholder("Search", MUTED)
                                .color(INK)
                                .grow(1.0)
                                .min_w(0.0)
                                .single_line()
                                .caret(ACCENT, ACCENT.alpha(0.25))
                                .on_edit(|desktop: &mut Desktop| &mut desktop.search)
                                .on_input_change(Desktop::search_history),
                        ),
                )
                .child(
                    icon_button("refresh-history", "Refresh history", &ic::REFRESH)
                        .on_press(|desktop: &mut Desktop| desktop.history(false)),
                )
                .child(
                    icon_button("new-chat", "New chat", &ic::PLUS)
                        .help(format!("New chat ({})", keyhint("N")))
                        .fill(ACCENT_SURFACE)
                        .on_press(Desktop::new_chat),
                ),
        )
        .children(s.unread_only.then(|| {
            row()
                .key("unread-filter")
                .role("button")
                .label("Show all chats")
                .h(32.0)
                .px(17.0)
                .center_y()
                .gap(6.0)
                .hover_fill(PANEL)
                .child(label("Unread only", STRONG, AMBER))
                .child(spacer())
                .child(glyph(&ic::CLOSE, 14.0, MUTED))
                .on_press(Desktop::toggle_unread)
        }))
        .child(
            session_view::scroller::scroller("history-scroll")
                .stable_gutter()
                .always_visible()
                .build::<Desktop>(palette, col().grow(1.0).min_h(0.0).w_full(), list.px(10.0)),
        )
        .child(rule())
        .child(
            row()
                .key("gateway-footer")
                .h(28.0)
                .px(12.0)
                .gap(7.0)
                .center_y()
                .child(
                    label("Local gateway", STRONG, MUTED)
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate(),
                )
                .child(status(s)),
        )
}

fn history_menu(item: &HistoryItem, menu: &HistoryMenu, palette: &Pal, overlays: &mut Vec<El>) {
    let read_id = item.id.clone();
    let pin_id = item.id.clone();
    let unread = item.unread;
    let pinned = item.pinned;
    let kit = session_view::palette::kit(palette);
    let popover = Popover::new("history-actions").placement(Placement::BottomStart);
    let popover = if let Some(pointer) = menu.pointer {
        popover.at(pointer.x, pointer.y).gutter(0.0)
    } else {
        popover
            .anchor_key(format!("history-menu-{}", item.id))
            .gutter(4.0)
    };
    popover
        .width(175.0)
        .padding(4.0)
        .surface_fill(PANEL)
        .label("Chat actions")
        .open(true)
        .on_close(|app: &mut Desktop| app.history_menu = None)
        .child(
            col()
                .w_full()
                .gap(2.0)
                .child(
                    history_action(
                        "pin-chat",
                        if pinned { "Unpin chat" } else { "Pin chat" },
                        &PIN,
                    )
                    .on_press(move |app: &mut Desktop| {
                        app.set_sidebar_flag(&pin_id, SidebarFlag::Pinned, !pinned)
                    }),
                )
                .child(
                    history_action(
                        "mark-chat",
                        if unread {
                            "Mark as read"
                        } else {
                            "Mark as unread"
                        },
                        &ic::COMMENT,
                    )
                    .on_press(move |app: &mut Desktop| {
                        app.set_sidebar_flag(&read_id, SidebarFlag::Unread, !unread)
                    }),
                ),
        )
        .build_overlay(&kit, overlays);
}

fn history_action(key: &str, name: &str, shape: &'static Icon) -> El {
    row()
        .key(key.to_owned())
        .role("button")
        .label(name.to_owned())
        .w_full()
        .h(31.0)
        .center_y()
        .px(8.0)
        .gap(8.0)
        .radius(5.0)
        .hover_fill(HOVER)
        .child(glyph(shape, 15.0, MUTED))
        .child(label(name, BODY, INK))
}

fn status(s: &Desktop) -> El {
    let (value, color) = match s.link {
        Link::Connecting => ("Connecting", AMBER),
        Link::Connected => ("Connected", ACCENT),
        Link::Offline(_) => ("Offline", AMBER),
        Link::Preview => ("Preview", MUTED),
    };
    row()
        .key(match s.link {
            Link::Connected => "connected",
            Link::Offline(_) => "offline",
            Link::Connecting => "connecting",
            Link::Preview => "preview",
        })
        .gap(6.0)
        .center_y()
        .child(el().size(6.0, 6.0).radius(3.0).fill(color))
        .child(label(value, META, color))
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
        .children((s.unread_count > 0 || s.unread_only).then(|| {
            let count = s.unread_count;
            let action = if s.unread_only {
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
        }));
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
        .on_press(|desktop: &mut Desktop, tx: &mut Tx| desktop.browser.toggle(tx)),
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

#[cfg(windows)]
pub fn browser_window(s: &Desktop, _: &mut Cx<Desktop>) -> El {
    if s.browser.detached() && s.browser.open {
        browser_sidebar(s, None)
    } else {
        el().w_full().h_full().fill(CANVAS)
    }
}

#[cfg(windows)]
fn browser_sidebar(s: &Desktop, width: Option<f32>) -> El {
    let tab = s.browser.tab();
    let loading = tab.is_some_and(|tab| tab.loading);
    let pane = col()
        .key("browser-sidebar")
        .h_full()
        .min_w(0.0)
        .min_h(0.0)
        .fill(CANVAS);
    let pane = if let Some(width) = width {
        pane.w(width).shrink_by(0.0)
    } else {
        pane.grow(1.0)
    };
    pane.child(browser_tabs(s))
        .child(
            row()
                .key("browser-toolbar")
                .role("toolbar")
                .label("Browser")
                .h(46.0)
                .w_full()
                .px(7.0)
                .gap(3.0)
                .fill(PANEL)
                .center_y()
                .child(browser_button(
                    "browser-back",
                    "Go back",
                    &ic::ARROW_LEFT,
                    tab.is_some_and(|tab| tab.back),
                    |desktop: &mut Desktop| desktop.browser.navigate_history(true),
                ))
                .child(browser_button(
                    "browser-forward",
                    "Go forward",
                    &ic::ARROW_RIGHT,
                    tab.is_some_and(|tab| tab.forward),
                    |desktop: &mut Desktop| desktop.browser.navigate_history(false),
                ))
                .child(browser_button(
                    "browser-reload",
                    if loading {
                        "Stop loading"
                    } else {
                        "Reload page"
                    },
                    if loading {
                        &ic::STOP
                    } else {
                        &ic::OUTLINE_ROTATE_CLOCKWISE
                    },
                    loading || s.browser.current_url().is_some(),
                    |desktop: &mut Desktop| desktop.browser.reload_or_stop(),
                ))
                .child(
                    framed(row().grow(1.0).min_w(60.0).h(31.0).px(8.0).center_y())
                        .fill(CANVAS)
                        .child(
                            text_input(&s.browser.address, BODY)
                                .key("browser-address")
                                .label("Web address")
                                .placeholder("URL or file path", MUTED)
                                .color(INK)
                                .caret(ACCENT, ACCENT.alpha(0.25))
                                .single_line()
                                .grow(1.0)
                                .min_w(0.0)
                                .on_edit(|desktop: &mut Desktop| &mut desktop.browser.address)
                                .on_submit(|desktop: &mut Desktop, tx: &mut Tx| {
                                    desktop.browser.submit_address();
                                    if desktop.browser.error.is_none() {
                                        tx.blur();
                                    }
                                }),
                        ),
                )
                .child(browser_button(
                    "browser-vault",
                    "Hermes Vault",
                    &VAULT_KEY,
                    s.browser.can_use_vault(),
                    Desktop::browser_vault,
                ))
                .child(browser_button(
                    "browser-annotate",
                    if s.browser.annotation.active() {
                        "Cancel annotation"
                    } else {
                        "Annotate page"
                    },
                    &PAGE_NOTE,
                    s.browser.can_annotate(),
                    |desktop: &mut Desktop| desktop.browser.toggle_annotation(),
                ))
                .child(browser_button(
                    "browser-more",
                    "Browser actions",
                    &ic::OUTLINE_DOTS,
                    true,
                    |desktop: &mut Desktop| {
                        desktop.browser.options = !desktop.browser.options;
                        desktop.browser.close_vault();
                        desktop.browser.cancel_annotation();
                    },
                )),
        )
        .children(s.browser.options.then(|| browser_actions(s)))
        .children(s.browser.vault.open.then(|| browser_vault(s)))
        .children(
            (s.browser.annotation.active() || s.browser.notes_count() > 0)
                .then(|| browser_annotation(s)),
        )
        .child(rule())
        .children(
            s.browser
                .error
                .or_else(|| tab.and_then(|tab| tab.problem))
                .map(|error| label(error, BODY, AMBER).px(10.0).py(7.0).wrap()),
        )
        .children(
            s.browser
                .notice
                .map(|notice| label(notice, META, MUTED).px(10.0).py(4.0).wrap()),
        )
        .children(
            tab.filter(|tab| tab.needs_view() && s.browser.vault.unlocking.is_none())
                .map(|tab| {
                    el().key(format!("browser-webview-{}", tab.id))
                        .grow(1.0)
                        .w_full()
                        .min_h(0.0)
                        .native_view(&tab.slot)
                }),
        )
}

#[cfg(windows)]
fn browser_tabs(s: &Desktop) -> El {
    row()
        .key("browser-tabs")
        .w_full()
        .h(35.0)
        .px(6.0)
        .gap(3.0)
        .center_y()
        .fill(SIDEBAR)
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .h(30.0)
                .scroll_x()
                .scroll_x_wheel(true)
                .child(row().gap(3.0).children(s.browser.tabs.iter().map(|tab| {
                    let id = tab.id;
                    let active = id == s.browser.active;
                    row()
                        .h(29.0)
                        .w(138.0)
                        .shrink_by(0.0)
                        .radius(5.0)
                        .center_y()
                        .fill(if active { HOVER } else { SIDEBAR })
                        .on_middle_press(move |desktop: &mut Desktop| desktop.browser.close_tab(id))
                        .child(
                            row()
                                .key(format!("browser-tab-{id}"))
                                .grow(1.0)
                                .min_w(0.0)
                                .h_full()
                                .pl(9.0)
                                .center_y()
                                .role("button")
                                .help(&tab.title)
                                .hover(PANEL)
                                .child(
                                    label(&tab.title, BODY, if active { INK } else { MUTED })
                                        .truncate(),
                                )
                                .on_press(move |desktop: &mut Desktop| desktop.browser.select(id)),
                        )
                        .child(
                            icon_button(
                                &format!("browser-tab-close-{id}"),
                                "Close tab",
                                &ic::CLOSE,
                            )
                            .size(23.0, 24.0)
                            .on_press(move |desktop: &mut Desktop| desktop.browser.close_tab(id)),
                        )
                }))),
        )
        .child(
            icon_button("browser-tab-new", "New browser tab", &ic::PLUS)
                .size(25.0, 28.0)
                .on_press(|desktop: &mut Desktop, tx: &mut Tx| desktop.browser.new_tab(tx)),
        )
        .child(browser_button(
            "browser-close",
            "Hide browser",
            &ic::CLOSE,
            true,
            |desktop: &mut Desktop| desktop.browser.hide(),
        ))
}

#[cfg(windows)]
fn browser_actions(s: &Desktop) -> El {
    let copy = icon_button("browser-copy", "Copy address", &ic::COPY).size(26.0, 28.0);
    let copy = if let Some(url) = s.browser.current_url() {
        let url = url.to_owned();
        copy.on_press(move |desktop: &mut Desktop, tx: &mut Tx| {
            tx.copy(url.clone());
            desktop.browser.options = false;
        })
    } else {
        copy.opacity(0.42).inert()
    };
    col()
        .key("browser-actions")
        .w_full()
        .gap(4.0)
        .px(8.0)
        .py(4.0)
        .fill(PANEL)
        .child(
            row()
                .gap(4.0)
                .child(copy)
                .child(browser_external(s))
                .child(
                    vault_action("browser-local-file", "Open file…")
                        .on_press(Desktop::browse_local_file),
                )
                .child(
                    vault_action(
                        "browser-detach",
                        if s.browser.detached() {
                            "Dock browser"
                        } else {
                            "Pop out"
                        },
                    )
                    .on_press(|desktop: &mut Desktop, tx: &mut Tx| {
                        desktop.browser.toggle_detached(tx)
                    }),
                ),
        )
        .child(
            row()
                .key("browser-devtools")
                .h(28.0)
                .px(8.0)
                .center_y()
                .radius(5.0)
                .role("button")
                .hover(HOVER)
                .child(label("Developer tools", BODY, INK))
                .on_press(|desktop: &mut Desktop| desktop.browser.devtools()),
        )
}

#[cfg(windows)]
fn browser_annotation(s: &Desktop) -> El {
    let annotation = &s.browser.annotation;
    let count = s.browser.notes_count();
    let mut panel = col()
        .key("browser-note-panel")
        .w_full()
        .gap(5.0)
        .px(9.0)
        .py(6.0)
        .fill(PANEL);
    if let Some(target) = &annotation.target {
        let save = |desktop: &mut Desktop, _: &mut Tx| desktop.browser.save_annotation();
        panel = panel
            .child(label(target, STRONG, INK).truncate())
            .child(
                framed(row().px(8.0).h(31.0).center_y()).child(
                    text_input(&annotation.text, BODY)
                        .key("browser-note")
                        .label("Page note")
                        .placeholder("Write a note", MUTED)
                        .single_line()
                        .color(INK)
                        .w_full()
                        .on_edit(|desktop: &mut Desktop| &mut desktop.browser.annotation.text)
                        .on_submit(save),
                ),
            )
            .child(
                row()
                    .gap(4.0)
                    .child(if annotation.capturing() {
                        vault_action("browser-note-save", "Capturing…").inert()
                    } else {
                        vault_action("browser-note-save", "Add note").on_press(save)
                    })
                    .child(
                        vault_action("browser-note-cancel", "Cancel")
                            .on_press(|desktop: &mut Desktop| desktop.browser.cancel_annotation()),
                    ),
            );
    } else if annotation.active() {
        panel = panel.child(label("Click an element or drag over a region", BODY, MUTED));
    }
    if count > 0 {
        panel = panel.child(
            vault_action(
                "browser-notes-to-chat",
                &format!(
                    "Add {count} {} to chat",
                    if count == 1 { "note" } else { "notes" }
                ),
            )
            .on_press(Desktop::insert_browser_notes),
        );
    }
    panel
}

#[cfg(windows)]
fn browser_vault(s: &Desktop) -> El {
    let picker = &s.browser.vault;
    let panel = col()
        .key("browser-vault-picker")
        .w_full()
        .gap(4.0)
        .px(10.0)
        .py(8.0)
        .fill(PANEL)
        .child(label("Hermes Vault", STRONG, INK));
    if let Some(source) = &picker.unlocking {
        let enter_password = |desktop: &mut Desktop, tx: &mut Tx| {
            desktop.unlock_browser_vault();
            tx.blur();
        };
        return panel
            .child(
                label(format!("Unlock {}", source.label), BODY, MUTED).key("vault-unlock-heading"),
            )
            .child(
                framed(row().key("vault-unlock-field").px(8.0).h(32.0).center_y()).child(
                    text_input(&picker.password, BODY)
                        .key("vault-password")
                        .label("Master password")
                        .placeholder("Master password", MUTED)
                        .secure()
                        .single_line()
                        .color(INK)
                        .w_full()
                        .on_edit(|desktop: &mut Desktop| &mut desktop.browser.vault.password)
                        .on_submit(enter_password),
                ),
            )
            .child(
                row()
                    .key("vault-unlock-actions")
                    .gap(6.0)
                    .child(
                        vault_action("vault-cancel", "Cancel").on_press(|desktop: &mut Desktop| {
                            desktop.browser.cancel_vault_unlock()
                        }),
                    )
                    .child(if picker.loading {
                        vault_action("vault-unlock", "Unlocking…").inert()
                    } else {
                        vault_action("vault-unlock", "Unlock").on_press(enter_password)
                    }),
            );
    }
    let panel = if picker.loading || picker.logins.is_empty() {
        panel.child(label(
            if picker.loading {
                "Loading logins…"
            } else {
                "No saved logins for this site"
            },
            BODY,
            MUTED,
        ))
    } else {
        panel.child(col().max_h(160.0).scroll(ScrollSpec::default()).children(
            picker.logins.iter().enumerate().map(|(i, login)| {
                let handle = login.id.clone();
                row()
                    .key(format!("browser-vault-login-{i}"))
                    .w_full()
                    .h(32.0)
                    .px(8.0)
                    .gap(8.0)
                    .center_y()
                    .role("button")
                    .radius(5.0)
                    .hover(HOVER)
                    .child(label(&login.label, STRONG, INK).truncate())
                    .child(
                        label(&login.identifier, BODY, MUTED)
                            .grow(1.0)
                            .min_w(0.0)
                            .truncate(),
                    )
                    .on_press(move |desktop: &mut Desktop| desktop.fill_browser_login(&handle))
            }),
        ))
    };
    panel.children(picker.locked.iter().map(|source| {
        let source = source.clone();
        vault_action(
            &format!("vault-source-{}", source.name),
            &format!("Unlock {}", source.label),
        )
        .on_press(move |desktop: &mut Desktop, tx: &mut Tx| {
            desktop.browser.choose_vault_source(source.clone(), tx)
        })
    }))
}

#[cfg(windows)]
fn vault_action(key: &str, caption: &str) -> El {
    row()
        .key(key)
        .role("button")
        .radius(5.0)
        .hover(HOVER)
        .px(8.0)
        .h(30.0)
        .center_y()
        .child(label(caption, BODY, INK))
}

#[cfg(windows)]
fn browser_button(
    key: &str,
    name: &str,
    glyph: &'static Icon,
    enabled: bool,
    action: impl Fn(&mut Desktop) + 'static,
) -> El {
    let button = icon_button(key, name, glyph)
        .size(26.0, 28.0)
        .shrink_by(0.0);
    if enabled {
        button.on_press(action)
    } else {
        button.opacity(0.42).inert()
    }
}

#[cfg(windows)]
fn browser_external(s: &Desktop) -> El {
    let button = icon_button(
        "browser-external",
        if s.browser.current_file().is_some() {
            "Open in default app"
        } else {
            "Open in system browser"
        },
        &ic::OUTLINE_ARROW_UP_RIGHT,
    )
    .size(26.0, 28.0)
    .shrink_by(0.0);
    if let Some(path) = s.browser.current_file() {
        let path = path.to_owned();
        button.on_press(move |desktop: &mut Desktop, tx: &mut Tx| {
            if tx.open_path(&path).is_err() {
                desktop.browser.error = Some("Could not open this file.");
            }
        })
    } else if let Some(url) = s.browser.current_url() {
        let url = url.to_owned();
        button.on_press(move |_: &mut Desktop, tx: &mut Tx| {
            let _ = tx.open_url_redacted_then(&url, |desktop: &mut Desktop, result, _| {
                if result.is_err() {
                    desktop.browser.error = Some("Could not open your system browser.");
                }
            });
        })
    } else {
        button.opacity(0.42).inert()
    }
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
                .children(s.permissions.front().map(approval))
                .children(s.model_confirmation.as_ref().map(|confirmation| {
                    framed(col().padding(12.0).gap(7.0).fill(PANEL))
                        .child(label(&confirmation.message, BODY, AMBER).wrap())
                        .child(
                            row()
                                .gap(7.0)
                                .child(
                                    button("confirm-model", "Change model")
                                        .on_press(Desktop::confirm_model),
                                )
                                .child(
                                    button("cancel-model", "Cancel").on_press(
                                        |app: &mut Desktop| app.model_confirmation = None,
                                    ),
                                ),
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

fn welcome() -> El {
    static ART: OnceLock<Pixels> = OnceLock::new();
    let art = ART.get_or_init(|| embedded_png(include_bytes!("../assets/hermes-welcome.png")));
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

fn context_meter(s: &Desktop) -> Option<El> {
    let Conversation::Chat(chat) = &s.conversation else {
        return None;
    };
    let usage = chat.usage?;
    let percent = usage.percent();
    let prefix = if usage.estimated { "Estimated " } else { "" };
    let description = format!(
        "{prefix}context usage - {} of {} tokens used - {} remaining",
        usage.used,
        usage.limit,
        usage.limit - usage.used
    );
    // Rasterize each percentage once at 3x for high-DPI windows.
    static RINGS: [OnceLock<Pixels>; 101] = [const { OnceLock::new() }; 101];
    let ring = RINGS[percent].get_or_init(|| {
        let mut pixels = Vec::with_capacity(54 * 54 * 4);
        for y in 0..54 {
            for x in 0..54 {
                let (dx, dy) = (x as f32 - 26.5, y as f32 - 26.5);
                let angle = dx.atan2(-dy).rem_euclid(std::f32::consts::TAU);
                let alpha = (3.5 - (dx.hypot(dy) - 22.0).abs()).clamp(0.0, 1.0);
                let color = if angle >= std::f32::consts::TAU * percent as f32 / 100.0 {
                    [66, 73, 77]
                } else if percent >= 80 {
                    [248, 196, 122]
                } else {
                    [118, 205, 181]
                };
                pixels.extend_from_slice(&color);
                pixels.push((alpha * 255.0) as u8);
            }
        }
        Pixels::from_rgba(54, 54, pixels)
    });
    let mark = if usage.estimated { "~" } else { "" };
    Some(
        row()
            .key("context-usage")
            .label(&description)
            .help(description)
            .center_y()
            .gap(5.0)
            .px(3.0)
            .h(28.0)
            .shrink_by(0.0)
            .child(el().size(18.0, 18.0).pixels(ring))
            .child(label(
                format!("{mark}{percent}%"),
                META,
                if percent >= 80 { AMBER } else { MUTED },
            )),
    )
}

fn composer(s: &Desktop) -> El {
    let running =
        matches!(&s.conversation, Conversation::Chat(chat) if matches!(chat.turn, Turn::Running));
    let can_send = s.can_send();
    let review = s.chat_source().filter(|source| source.confirm_send());
    let mut submit = el()
        .key("submit")
        .role("button")
        .size(35.0, 35.0)
        .radius(8.0)
        .center();
    if s.can_stop() && !can_send {
        submit = submit
            .label("Stop Hermes")
            .help("Stop Hermes")
            .fill(AMBER)
            .hover_fill(INK)
            .on_press(|desktop: &mut Desktop| {
                desktop.stop();
            })
            .child(el().size(11.0, 11.0).radius(2.0).fill(CANVAS));
    } else {
        let action = if let Some(source) = review {
            if source.is_known() {
                format!("Review send to {}", source.label())
            } else {
                "Review send".into()
            }
        } else if running {
            "Steer Hermes".into()
        } else {
            "Send message".into()
        };
        submit = submit
            .label(&action)
            .help(action)
            .fill(if can_send { ACCENT } else { ACCENT_SURFACE })
            .child(glyph(
                &ic::ARROW_UP,
                19.0,
                if can_send { ON_ACCENT } else { MUTED },
            ));
        if can_send && s.send_confirmation.is_none() {
            submit = submit.hover_fill(INK).on_press(Desktop::send);
        }
    }
    framed(col().key("composer").w_full().fill(PANEL).gap(8.0))
        .on_drop_files(Desktop::attach_files)
        .children((!s.draft_files().is_empty()).then(|| {
            row()
                .w_full()
                .flex_wrap()
                .gap(6.0)
                .px(12.0)
                .pt(10.0)
                .children(s.draft_files().iter().enumerate().map(|(index, path)| {
                    let name = path.file_name().unwrap_or_default().to_string_lossy();
                    row()
                        .key(format!("attachment-{index}"))
                        .center_y()
                        .gap(4.0)
                        .pl(9.0)
                        .radius(6.0)
                        .fill(HOVER)
                        .help(path.display().to_string())
                        .child(label(name.as_ref(), BODY, INK).max_w(170.0).truncate())
                        .child(
                            icon_button(
                                &format!("remove-file-{index}"),
                                &format!("Remove {name}"),
                                &ic::CLOSE,
                            )
                            .on_press(move |app: &mut Desktop| app.remove_file(index)),
                        )
                }))
        }))
        .children((!s.draft_images().is_empty()).then(|| image_previews(s)))
        .child(
            el().key("composer-scroll")
                .w_full()
                .max_h(140.0)
                .scroll(ScrollSpec::default())
                .child(
                    text_input(s.draft_text(), TextStyle::new(15.0, 460.0).lh(22.0))
                        .key("composer-input")
                        .label("Message Hermes")
                        .w_full()
                        .min_h(61.0)
                        .px(15.0)
                        .pt(13.0)
                        .color(INK)
                        .placeholder("Message Hermes…", QUIET)
                        .caret(ACCENT, ACCENT.alpha(0.25))
                        .on_edit(Desktop::edit_draft)
                        .on_input_change(Desktop::draft_changed)
                        .on_input_paste(Desktop::paste_image)
                        .on_submit(|desktop: &mut Desktop, tx: &mut Tx| {
                            if !tx.key_repeat() {
                                desktop.send(tx);
                            }
                        }),
                ),
        )
        .child(
            row()
                .key(match s.conversation {
                    Conversation::Chat(ref chat) if matches!(chat.turn, Turn::Idle) => "chat-idle",
                    Conversation::Chat(_) => "chat-running",
                    _ => "composer-actions",
                })
                .px(9.0)
                .pb(9.0)
                .gap(5.0)
                .center_y()
                .child(
                    icon_button("attach-files", "Attach files", &ic::PLUS)
                        .on_press(Desktop::choose_files),
                )
                .children(context_meter(s))
                .child(spacer())
                .child(model_control(s))
                .children(matches!(s.link, Link::Connected).then(|| effort_control(s)))
                .children((can_send && s.can_stop()).then(|| {
                    icon_button("stop", "Stop Hermes", &ic::STOP).on_press(|app: &mut Desktop| {
                        app.stop();
                    })
                }))
                .child(submit),
        )
}

fn image_previews(s: &Desktop) -> El {
    let files: Arc<[_]> = s
        .draft_images()
        .iter()
        .map(|image| image.attachment.clone())
        .collect();
    row()
        .key("pasted-images")
        .gap(8.0)
        .w_full()
        .flex_wrap()
        .px(12.0)
        .pt(12.0)
        .children(files.iter().enumerate().map(|(index, attachment)| {
            let thumbnail = s.media_store().image_sized(attachment, 100.0).map(|image| {
                let preview = el()
                    .key(format!("open-image-{index}"))
                    .size(70.0, 54.0)
                    .role("button")
                    .label(format!("Preview {}", attachment.name))
                    .radius(6.0)
                    .pixels_fit(image.pixels(), SurfaceFit::Fit);
                opens(
                    s,
                    preview,
                    el().size(70.0, 54.0),
                    Strip::new("composer-pasted-images", files.clone(), index),
                    image,
                    None,
                )
            });
            el().key(format!("pasted-image-{index}"))
                .size(70.0, 54.0)
                .radius(6.0)
                .border(1.0, STROKE)
                .fill(CANVAS)
                .children(thumbnail)
                .child(
                    icon_button(
                        &format!("remove-image-{index}"),
                        "Remove pasted image",
                        &ic::CLOSE,
                    )
                    .label(format!("Remove pasted image {}", index + 1))
                    .pin(None, Some(2.0), Some(2.0), None)
                    .size(23.0, 23.0)
                    .fill(CANVAS)
                    .on_press(move |desktop: &mut Desktop, tx: &mut Tx| {
                        desktop.remove_image(index);
                        tx.focus("composer-input", false);
                    }),
                )
        }))
}

fn model_control(s: &Desktop) -> El {
    let name = s.selected_model_name().unwrap_or("Default model");
    let control = row()
        .key("model-control")
        .h(29.0)
        .max_w(180.0)
        .px(7.0)
        .gap(4.0)
        .center_y()
        .radius(6.0)
        .child(
            label(name.rsplit('/').next().unwrap_or(name), BODY, INK)
                .shrink()
                .min_w(0.0)
                .truncate(),
        );
    if s.locked() || !matches!(s.link, Link::Connected) {
        return control;
    }
    control
        .role("button")
        .label("Choose model")
        .help(name.to_owned())
        .fill(if s.model_picker {
            ACCENT_SURFACE
        } else {
            HOVER
        })
        .hover_fill(HOVER)
        .on_press(Desktop::toggle_models)
        .child(glyph(&ic::CHEVRON_DOWN, 15.0, QUIET))
}

fn effort_labels(level: &str) -> (&str, &str) {
    match level {
        "" => ("Profile default", "Effort"),
        "none" => ("Thinking off", "Off"),
        "minimal" => ("Minimal", "Min"),
        "low" => ("Low", "Low"),
        "medium" => ("Medium", "Med"),
        "high" => ("High", "High"),
        "xhigh" => ("Extra high", "XHigh"),
        "max" => ("Max", "Max"),
        "ultra" => ("Ultra", "Ultra"),
        _ => (level, level),
    }
}

fn effort_control(s: &Desktop) -> El {
    let effort = s.effective_effort();
    let (name, short) = effort_labels(effort);
    let clamped = !effort.is_empty() && !s.effort_wire.is_empty() && s.effort_wire != effort;
    let (caption, help) = if clamped {
        let (wire, wire_short) = effort_labels(&s.effort_wire);
        (
            format!("{short} → {wire_short}"),
            format!("Reasoning effort: {name}. This route sends {wire}."),
        )
    } else {
        (short.to_owned(), format!("Reasoning effort: {name}"))
    };
    let control = row()
        .key("effort-control")
        .h(29.0)
        .px(7.0)
        .gap(4.0)
        .center_y()
        .radius(6.0)
        .child(label(caption, BODY, INK).truncate());
    if s.locked() {
        return control;
    }
    control
        .role("button")
        .label("Choose reasoning effort")
        .help(help)
        .fill(if s.effort_picker {
            ACCENT_SURFACE
        } else {
            HOVER
        })
        .hover_fill(HOVER)
        .on_press(Desktop::toggle_effort)
        .child(glyph(&ic::CHEVRON_DOWN, 15.0, QUIET))
}

fn effort_picker(s: &Desktop, palette: &Pal, width: f32, height: f32, layer: &mut Vec<El>) {
    let model = s.selected_model_name().unwrap_or("Default model");
    let heading = label(model.rsplit('/').next().unwrap_or(model), STRONG, INK).truncate();
    let mut kit = Arc::unwrap_or_clone(session_view::palette::kit(palette));
    kit.c.bg_accent = ACCENT;
    kit.c.knob_on = ON_ACCENT;
    kit.c.layer_04 = STROKE;
    kit.c.knob = MUTED;
    let options = s.reasoning_options();
    let capabilities = s.model_capabilities();
    let fast_param = capabilities.is_some_and(|caps| caps.fast);
    let speed = s.speed();
    let switch = |key: &str, caption: &str, toggle: El| {
        row()
            .key(key.to_owned())
            .w_full()
            .h(30.0)
            .shrink_by(0.0)
            .px(8.0)
            .gap(7.0)
            .center_y()
            .child(label(caption, BODY, INK).grow(1.0).min_w(0.0).truncate())
            .child(toggle)
    };
    let mut settings = Vec::new();
    if options.is_some_and(|options| options.can_disable) {
        settings.push(switch(
            "thinking-setting",
            "Thinking",
            Switch::new(s.effective_effort() != "none")
                .flat()
                .label("Thinking")
                .hide_label()
                .control_size(ControlSize::Small)
                .on_toggle(Desktop::toggle_thinking)
                .build(&kit)
                .key("thinking-toggle"),
        ));
    }
    if fast_param {
        let target = if speed == Speed::Fast {
            Speed::Normal
        } else {
            Speed::Fast
        };
        settings.push(switch(
            "fast-setting",
            "Fast",
            Switch::new(speed == Speed::Fast)
                .flat()
                .label("Fast")
                .hide_label()
                .control_size(ControlSize::Small)
                .on_toggle(move |desktop: &mut Desktop| desktop.choose_speed(target))
                .build(&kit)
                .key("fast-toggle"),
        ));
    } else if let Some(variant) = s.model_variant("-fast") {
        settings.push(switch(
            "fast-setting",
            "Fast",
            Switch::new(variant.enabled)
                .flat()
                .label("Fast")
                .hide_label()
                .control_size(ControlSize::Small)
                .on_toggle(move |desktop: &mut Desktop| desktop.choose_model(variant.target))
                .build(&kit)
                .key("fast-toggle"),
        ));
    } else if speed != Speed::Normal {
        settings.push(switch(
            "fast-setting",
            "Use standard speed",
            Switch::new(false)
                .flat()
                .label("Use standard speed")
                .hide_label()
                .control_size(ControlSize::Small)
                .on_toggle(|desktop: &mut Desktop| desktop.choose_speed(Speed::Normal))
                .build(&kit)
                .key("fast-reset"),
        ));
    }
    if capabilities.is_some_and(|caps| caps.ultrafast) {
        let target = if speed == Speed::Ultrafast {
            Speed::Normal
        } else {
            Speed::Ultrafast
        };
        settings.push(switch(
            "ultrafast-setting",
            "Ultrafast",
            Switch::new(speed == Speed::Ultrafast)
                .flat()
                .label("Ultrafast")
                .hide_label()
                .control_size(ControlSize::Small)
                .on_toggle(move |desktop: &mut Desktop| desktop.choose_speed(target))
                .build(&kit)
                .key("ultrafast-toggle"),
        ));
    }
    if let Some(variant) = s.model_variant("-900k") {
        let tokens = variant.context_window.unwrap_or(900_000);
        let caption = format!("{}K context", (tokens as f64 / 1000.0).round());
        settings.push(switch(
            "context-setting",
            &caption,
            Switch::new(variant.enabled)
                .flat()
                .label(&caption)
                .hide_label()
                .control_size(ControlSize::Small)
                .on_toggle(move |desktop: &mut Desktop| desktop.choose_model(variant.target))
                .build(&kit)
                .key("context-toggle"),
        ));
    }
    let has_settings = !settings.is_empty();
    let rows = if let Some(options) = s.reasoning_options() {
        let choices = std::iter::once("").chain(options.levels().iter().copied());
        let current = s.effective_effort();
        let checked = if !options.levels().contains(&current)
            && options.levels().contains(&s.effort_wire.as_str())
        {
            s.effort_wire.as_str()
        } else {
            current
        };
        col().w_full().gap(2.0).children(choices.map(|effort| {
            let (caption, _) = effort_labels(effort);
            let selected = !effort.is_empty() && checked == effort;
            let next = s.next_effort == Some(effort);
            row()
                .key(format!(
                    "effort-{}",
                    if effort.is_empty() { "default" } else { effort }
                ))
                .role("button")
                .label(if selected {
                    format!("{caption}, current effort")
                } else {
                    caption.into()
                })
                .w_full()
                .h(31.0)
                .shrink_by(0.0)
                .px(8.0)
                .gap(6.0)
                .center_y()
                .radius(6.0)
                .fill(if selected { ACCENT_SURFACE } else { PANEL })
                .hover_fill(HOVER)
                .child(label(caption, BODY, if selected { ACCENT } else { INK }).grow(1.0))
                .children(next.then(|| label("Next turn", META, MUTED)))
                .children(selected.then(|| glyph(&ic::CHECK, 14.0, ACCENT)))
                .on_press(move |desktop: &mut Desktop| desktop.choose_effort(effort))
        }))
    } else {
        col().child(
            label(
                if !s.catalog_loaded() {
                    "Loading reasoning options…"
                } else {
                    "No reasoning options for this model"
                },
                BODY,
                MUTED,
            )
            .wrap()
            .px(6.0)
            .py(6.0),
        )
    };
    let scroll = session_view::scroller::scroller("effort-scroll").build::<Desktop>(
        palette,
        col().w_full().max_h((height * 0.72).min(440.0)),
        col()
            .w_full()
            .gap(3.0)
            .children(has_settings.then(|| label("Options", META, MUTED).px(7.0)))
            .children(settings)
            .children((has_settings && options.is_some()).then(rule))
            .children(
                options
                    .is_some()
                    .then(|| label("Effort", META, MUTED).px(7.0)),
            )
            .children((options.is_some() || !has_settings).then_some(rows)),
    );
    Popover::new("effort-picker")
        .anchor_key("effort-control")
        .placement(Placement::TopEnd)
        .gutter(8.0)
        .width((width - 24.0).clamp(0.0, 232.0))
        .padding(8.0)
        .surface_fill(PANEL)
        .label("Reasoning effort")
        .open(true)
        .on_close(|desktop: &mut Desktop| desktop.effort_picker = false)
        .child(
            col()
                .w_full()
                .gap(5.0)
                .shrink()
                .min_h(0.0)
                .child(col().px(7.0).py(3.0).child(heading).child(label(
                    "Reasoning effort",
                    META,
                    MUTED,
                )))
                .child(rule())
                .child(scroll),
        )
        .build_overlay(&kit, layer);
}

fn model_picker(s: &Desktop, palette: &Pal, width: f32, height: f32, layer: &mut Vec<El>) {
    let query = s.model_search.text.to_lowercase();
    let mut matches: Vec<_> = s
        .models()
        .iter()
        .enumerate()
        .filter(|(_, model)| {
            let name =
                format!("{} {} {}", model.id, model.provider, model.provider_name).to_lowercase();
            query.split_whitespace().all(|word| name.contains(word))
        })
        .collect();
    matches.sort_by_key(|(_, model)| !s.is_current_model(model));
    let first_match = matches.first().map(|(index, _)| *index);
    let empty = if s.models().is_empty() {
        "Loading models…"
    } else {
        "No matching models"
    };
    let choices = matches.into_iter().map(|(index, model)| {
        let selected = s.is_current_model(model);
        let name = &model.id;
        row()
            .key(format!("model-{index}"))
            .role("button")
            .label(format!(
                "{name}, {}{}",
                model.provider_name,
                if selected { ", current model" } else { "" }
            ))
            .help(format!("{name} · {}", model.provider_name))
            .h(36.0)
            .w_full()
            .shrink_by(0.0)
            .px(8.0)
            .gap(8.0)
            .center_y()
            .radius(6.0)
            .fill(if selected { ACCENT_SURFACE } else { PANEL })
            .hover_fill(HOVER)
            .child(
                el().size(14.0, 14.0)
                    .children(selected.then(|| glyph(&ic::CHECK, 14.0, ACCENT))),
            )
            .child(
                label(name, BODY, if selected { ACCENT } else { INK })
                    .grow(1.0)
                    .min_w(0.0)
                    .truncate(),
            )
            .child(
                label(&model.provider_name, META, MUTED)
                    .max_w(126.0)
                    .truncate(),
            )
            .on_press(move |desktop: &mut Desktop| desktop.choose_model(index))
    });
    let search = row()
        .h(36.0)
        .px(9.0)
        .gap(8.0)
        .radius(6.0)
        .fill(CANVAS)
        .center_y()
        .child(glyph(&ic::MAGNIFYING_GLASS, 15.0, MUTED))
        .child(
            text_input(&s.model_search, BODY)
                .key("model-search")
                .label("Search models and providers")
                .placeholder("Search models or providers", MUTED)
                .color(INK)
                .grow(1.0)
                .min_w(0.0)
                .single_line()
                .caret(ACCENT, ACCENT.alpha(0.25))
                .on_edit(|desktop: &mut Desktop| &mut desktop.model_search)
                .on_input_change(|_: &mut Desktop, tx: &mut Tx| tx.scroll_to_y("model-scroll", 0.0))
                .on_submit(move |desktop: &mut Desktop, tx: &mut Tx| {
                    if !tx.key_repeat()
                        && let Some(index) = first_match
                    {
                        desktop.choose_model(index);
                    }
                }),
        );
    let list = if first_match.is_none() {
        label(empty, BODY, MUTED).px(8.0).py(10.0)
    } else {
        session_view::scroller::scroller("model-scroll")
            .always_visible()
            .stable_gutter()
            .build::<Desktop>(
                palette,
                col().w_full().max_h((height * 0.48).min(336.0)),
                col().gap(2.0).w_full().children(choices),
            )
    };
    Popover::new("model-picker")
        .anchor_key("model-control")
        .placement(Placement::TopEnd)
        .gutter(8.0)
        .width((width - 24.0).clamp(0.0, 432.0))
        .padding(8.0)
        .surface_fill(PANEL)
        .label("Choose model")
        .open(true)
        .on_close(|desktop: &mut Desktop| desktop.model_picker = false)
        .child(
            col()
                .gap(6.0)
                .w_full()
                .shrink()
                .min_h(0.0)
                .child(search)
                .child(list),
        )
        .build_overlay(&session_view::palette::kit(palette), layer);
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

fn approval(request: &Permission) -> El {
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
                        desktop.approve(Some(choice.clone()))
                    })
                }))
                .child(
                    button("cancel-permission", "Cancel request")
                        .on_press(|desktop: &mut Desktop| desktop.approve(None)),
                ),
        )
}
