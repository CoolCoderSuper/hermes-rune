use super::*;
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

pub(super) fn composer(s: &Desktop) -> El {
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
            col()
                .key("composer-scroll")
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
        .fill(if s.selection.picker {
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
    let clamped = !effort.is_empty()
        && !s.selection.effort_wire.is_empty()
        && s.selection.effort_wire != effort;
    let (caption, help) = if clamped {
        let (wire, wire_short) = effort_labels(&s.selection.effort_wire);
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
        .fill(if s.selection.effort_picker {
            ACCENT_SURFACE
        } else {
            HOVER
        })
        .hover_fill(HOVER)
        .on_press(Desktop::toggle_effort)
        .child(glyph(&ic::CHEVRON_DOWN, 15.0, QUIET))
}

pub(super) fn effort_picker(
    s: &Desktop,
    palette: &Pal,
    width: f32,
    height: f32,
    layer: &mut Vec<El>,
) {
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
    let mut settings = Vec::new();
    let mut setting = |key: &str, caption: &str, toggle: Switch| {
        let toggle = toggle
            .flat()
            .label(caption)
            .hide_label()
            .control_size(ControlSize::Small)
            .build(&kit)
            .key(format!("{key}-toggle"));
        settings.push(
            row()
                .key(format!("{key}-setting"))
                .w_full()
                .h(30.0)
                .shrink_by(0.0)
                .px(8.0)
                .gap(7.0)
                .center_y()
                .child(label(caption, BODY, INK).grow(1.0).min_w(0.0).truncate())
                .child(toggle),
        );
    };
    let speed_toggle = |mode| {
        let enabled = speed == mode;
        let target = if enabled { Speed::Normal } else { mode };
        Switch::new(enabled).on_toggle(move |desktop: &mut Desktop| desktop.choose_speed(target))
    };
    if options.is_some_and(|options| options.can_disable) {
        setting(
            "thinking",
            "Thinking",
            Switch::new(s.effective_effort() != "none").on_toggle(Desktop::toggle_thinking),
        );
    }
    if fast_param {
        setting("fast", "Fast", speed_toggle(Speed::Fast));
    } else if let Some(variant) = s.model_variant("-fast") {
        setting(
            "fast",
            "Fast",
            Switch::new(variant.enabled)
                .on_toggle(move |desktop: &mut Desktop| desktop.choose_model(variant.target)),
        );
    } else if speed != Speed::Normal {
        setting(
            "fast",
            "Use standard speed",
            Switch::new(false)
                .on_toggle(|desktop: &mut Desktop| desktop.choose_speed(Speed::Normal)),
        );
    }
    if capabilities.is_some_and(|caps| caps.ultrafast) {
        setting("ultrafast", "Ultrafast", speed_toggle(Speed::Ultrafast));
    }
    if let Some(variant) = s.model_variant("-900k") {
        let tokens = variant.context_window.unwrap_or(900_000);
        let caption = format!("{}K context", (tokens as f64 / 1000.0).round());
        setting(
            "context",
            &caption,
            Switch::new(variant.enabled)
                .on_toggle(move |desktop: &mut Desktop| desktop.choose_model(variant.target)),
        );
    }
    let has_settings = !settings.is_empty();
    let rows = if let Some(options) = options {
        let choices = std::iter::once("").chain(options.levels().iter().copied());
        let current = s.effective_effort();
        let checked = if !options.levels().contains(&current)
            && options.levels().contains(&s.selection.effort_wire.as_str())
        {
            s.selection.effort_wire.as_str()
        } else {
            current
        };
        col().w_full().gap(2.0).children(choices.map(|effort| {
            let (caption, _) = effort_labels(effort);
            let selected = !effort.is_empty() && checked == effort;
            let next = s.selection.next_effort == Some(effort);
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
        .on_close(|desktop: &mut Desktop| desktop.selection.effort_picker = false)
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

pub(super) fn model_picker(
    s: &Desktop,
    palette: &Pal,
    width: f32,
    height: f32,
    layer: &mut Vec<El>,
) {
    let query = s.selection.search.text.to_lowercase();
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
            text_input(&s.selection.search, BODY)
                .key("model-search")
                .label("Search models and providers")
                .placeholder("Search models or providers", MUTED)
                .color(INK)
                .grow(1.0)
                .min_w(0.0)
                .single_line()
                .caret(ACCENT, ACCENT.alpha(0.25))
                .on_edit(|desktop: &mut Desktop| &mut desktop.selection.search)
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
        .on_close(|desktop: &mut Desktop| desktop.selection.picker = false)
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
