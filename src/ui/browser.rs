use super::*;
pub fn browser_window(s: &Desktop, _: &mut Cx<Desktop>) -> El {
    if s.browser.detached() && s.browser.open {
        browser_sidebar(s, None)
    } else {
        el().w_full().h_full().fill(CANVAS)
    }
}

pub(super) fn browser_sidebar(s: &Desktop, width: Option<f32>) -> El {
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
