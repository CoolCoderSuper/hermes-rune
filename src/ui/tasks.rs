use super::*;
use crate::app::tasks::{Action, Agent};
use crate::gateway::text as field;

static SUBAGENT: Icon = Icon {
    name: "hermes-subagent",
    view: 16.0,
    body: r#"<path d="M8 5.5v-3H5.5M2.5 9.5H1m14 0h-1.5M6 9v1m4-1v1M4.5 5.5h7a2 2 0 0 1 2 2v4a2 2 0 0 1-2 2h-7a2 2 0 0 1-2-2v-4a2 2 0 0 1 2-2Z" fill="none" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

pub fn toggle(s: &Desktop) -> El {
    let count = s.tasks.live();
    let mut active = s.tasks.open;
    #[cfg(windows)]
    if s.browser.open && !s.browser.detached() {
        active = false;
    }
    row()
        .key("toggle-agents")
        .role("button")
        .label("Subagents")
        .help("View subagent chats")
        .h(32.)
        .px(7.5)
        .gap(5.)
        .center_y()
        .radius(7.)
        .hover_fill(HOVER)
        .fill(if active { HOVER } else { PANEL })
        .child(glyph(
            &SUBAGENT,
            17.,
            if count > 0 { ACCENT } else { MUTED },
        ))
        .children((count > 0).then(|| label(count.to_string(), META, ACCENT)))
        .on_press(Desktop::toggle_agents)
}

fn title(a: &Agent) -> String {
    if a.goal.trim().is_empty() {
        format!("Agent {}", a.id)
    } else {
        a.goal.lines().next().unwrap_or_default().to_owned()
    }
}

fn agent_row(a: &Agent) -> El {
    let id = a.id.clone();
    let color = if a.live {
        ACCENT
    } else if matches!(a.status.as_str(), "failed" | "error") {
        AMBER
    } else {
        QUIET
    };
    let status = if a.live && !a.tool.is_empty() {
        &a.tool
    } else {
        &a.status
    };
    let name = title(a);
    row()
        .key(format!("agent-{id}"))
        .role("button")
        .label(&name)
        .help(if a.goal.is_empty() {
            name.clone()
        } else {
            a.goal.clone()
        })
        .on_press(move |s: &mut Desktop| s.tasks.select(&id))
        .w_full()
        .h(39.)
        .pl(10. + a.depth.min(4) as f32 * 12.)
        .pr(10.)
        .gap(9.)
        .center_y()
        .radius(7.)
        .hover_fill(HOVER)
        .child(el().size(6., 6.).radius(3.).fill(color))
        .child(label(name, BODY, INK).grow(1.).min_w(0.).truncate())
        .child(label(status, META, color).max_w(104.).truncate())
}

pub fn sidebar(s: &Desktop, p: &Pal, width: Option<f32>) -> El {
    let t = &s.tasks;
    let pane = col()
        .key("agent-sidebar")
        .h_full()
        .min_w(0.)
        .min_h(0.)
        .fill(CANVAS);
    let pane = if let Some(w) = width {
        pane.w(w).shrink_by(0.)
    } else {
        pane.grow(1.)
    };
    let bar = row().w_full().h(44.).px(8.).gap(5.).center_y();
    let Some(reader) = &t.reader else {
        let pane = pane
            .child(
                bar.pl(16.)
                    .child(label("Subagents", STRONG, INK))
                    .child(spacer())
                    .child(
                        icon_button("close-agents", "Close subagents", &ic::CLOSE)
                            .on_press(Desktop::toggle_agents),
                    ),
            )
            .child(rule())
            .children(
                (!t.error.is_empty()).then(|| label(&t.error, BODY, AMBER).padding(12.).wrap()),
            );
        if t.agents.is_empty() {
            return pane.child(label("No subagents in this chat", BODY, MUTED).padding(16.));
        }
        return pane.child(
            col()
                .key("agent-list")
                .w_full()
                .min_h(0.)
                .grow(1.)
                .padding(6.)
                .scroll(ScrollSpec::default())
                .children(
                    [true, false]
                        .into_iter()
                        .flat_map(|live| t.agents.iter().filter(move |a| a.live == live))
                        .map(agent_row),
                ),
        );
    };

    let heading = t
        .agents
        .iter()
        .find(|a| a.id == reader.child)
        .map(title)
        .unwrap_or_else(|| reader.child.clone());
    let pane = pane
        .child(
            bar.child(
                icon_button("back-agents", "Back to subagents", &ic::ARROW_LEFT)
                    .on_press(|s: &mut Desktop| s.tasks.reader = None),
            )
            .child(label(heading, STRONG, INK).grow(1.).min_w(0.).truncate()),
        )
        .child(rule())
        .children(
            (!reader.error.is_empty())
                .then(|| label(&reader.error, BODY, AMBER).padding(12.).wrap()),
        );
    let talk = &reader.talk;
    if talk.messages.is_empty() {
        return pane.children(reader.error.is_empty().then(|| {
            label(
                if reader.loading {
                    "Loading conversation…"
                } else {
                    "No messages yet"
                },
                BODY,
                MUTED,
            )
            .padding(14.)
        }));
    }
    pane.child(
        col()
            .key(format!("agent-view-{}", reader.child))
            .w_full()
            .grow(1.)
            .min_h(0.)
            .child(session_view::read_only(s, p, &talk.session, Some(talk))),
    )
}

pub fn panel(s: &Desktop) -> Option<El> {
    let t = &s.tasks;
    let n = t.processes.len();
    if n == 0 || !matches!(s.conversation, Conversation::Chat(_)) {
        return None;
    }
    let summary = if n == 1 {
        "1 background task running".to_owned()
    } else {
        format!("{n} background tasks running")
    };
    let header = row()
        .key("process-summary")
        .role("button")
        .h(34.)
        .w_full()
        .px(11.)
        .gap(8.)
        .center_y()
        .hover_fill(HOVER)
        .child(glyph(&ic::TERMINAL, 16., ACCENT))
        .child(label(summary, STRONG, INK))
        .child(spacer())
        .child(glyph(
            if t.expanded {
                &ic::CLOSE
            } else {
                &ic::CHEVRON_DOWN
            },
            14.,
            MUTED,
        ))
        .on_press(|s: &mut Desktop| {
            s.tasks.expanded = !s.tasks.expanded;
            s.tasks.confirm = false;
        });
    let pane = framed(col().w_full().fill(PANEL)).child(header);
    if !t.expanded {
        return Some(pane);
    }
    let mut list = col()
        .key("process-list")
        .max_h(200.)
        .scroll(ScrollSpec::default())
        .w_full()
        .padding(7.)
        .gap(5.);
    for p in &t.processes {
        let id = field(p, "session_id").to_owned();
        let command = field(p, "command");
        let selected = t.process == id;
        let key = id.clone();
        let mut line = row().w_full().center_y().gap(5.).child(
            row()
                .key(format!("process-{id}"))
                .role("button")
                .grow(1.)
                .min_w(0.)
                .center_y()
                .gap(6.)
                .h(32.)
                .px(6.)
                .radius(6.)
                .hover_fill(HOVER)
                .child(glyph(&ic::CHEVRON_DOWN, 13., MUTED))
                .child(
                    label(command.lines().next().unwrap_or("Process"), BODY, INK)
                        .min_w(0.)
                        .truncate(),
                )
                .on_press(move |s: &mut Desktop| {
                    s.tasks.process = if selected { String::new() } else { key.clone() };
                    s.tasks.confirm = false;
                }),
        );
        if selected && t.confirm {
            line = line
                .child(
                    button("cancel-stop", "Cancel")
                        .on_press(|s: &mut Desktop| s.tasks.confirm = false),
                )
                .child(
                    button("confirm-stop", "Stop process").on_press(move |s: &mut Desktop| {
                        s.tasks.confirm = false;
                        s.task_action(Action::Kill(id.clone()));
                    }),
                );
        } else {
            line = line.child(button(&format!("stop-{id}"), "Stop").on_press(
                move |s: &mut Desktop| {
                    s.tasks.process = id.clone();
                    s.tasks.confirm = true;
                },
            ));
        }
        list = list.child(line);
        if selected {
            let output = field(p, "output_tail");
            list = list.child(
                label(
                    if output.is_empty() {
                        "No output yet"
                    } else {
                        output
                    },
                    BODY,
                    MUTED,
                )
                .wrap()
                .selectable(true)
                .padding(7.),
            );
        }
    }
    Some(pane.child(rule()).child(list))
}
