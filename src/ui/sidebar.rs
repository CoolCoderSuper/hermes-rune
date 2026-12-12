use super::*;
pub(super) fn sidebar(s: &Desktop, width: f32, palette: &Pal) -> El {
    let search = s.history.search.text.trim().to_lowercase();
    let matches = |title: &str| search.is_empty() || title.to_lowercase().contains(&search);
    let loading = s.history.loading;
    let more = s.history.cursor.is_some();
    let sessions = s
        .history
        .items
        .iter()
        .filter(|item| (!s.history.unread_only || item.unread) && matches(&item.title));
    let mut list = col()
        .key(if s.history.items.is_empty() {
            "history-empty"
        } else {
            "history-rows"
        })
        .w_full()
        .shrink_by(0.0)
        .gap(3.0);
    let new_draft = !s.history.unread_only
        && s.active_session_id().is_some()
        && s.has_draft("")
        && matches("New chat");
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
        } else if s.history.unread_only {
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
            .history
            .menu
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
                        app.history.menu = Some(HistoryMenu {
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
                                app.history.menu =
                                    (!app.history.menu.as_ref().is_some_and(|menu| {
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
                            text_input(&s.history.search, BODY)
                                .key("history-search")
                                .label("Find a chat")
                                .help(format!("Find a chat ({})", keyhint("K")))
                                .placeholder("Search", MUTED)
                                .color(INK)
                                .grow(1.0)
                                .min_w(0.0)
                                .single_line()
                                .caret(ACCENT, ACCENT.alpha(0.25))
                                .on_edit(|desktop: &mut Desktop| &mut desktop.history.search)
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
        .children(s.history.unread_only.then(|| {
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

pub(super) fn history_menu(
    item: &HistoryItem,
    menu: &HistoryMenu,
    palette: &Pal,
    overlays: &mut Vec<El>,
) {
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
        .on_close(|app: &mut Desktop| app.history.menu = None)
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
