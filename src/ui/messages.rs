use super::*;
use opencode_kit::model::{Message, Part, Transcript};
use rune::{Align, Side};
use rune_kit::markdown::Rendered;
use session_view::timeline::{self, RowContent};

#[derive(Default)]
pub struct MessageNav {
    top: Option<String>,
    active: Option<usize>,
    hovered: Option<(usize, usize)>,
}

impl Desktop {
    pub fn track_message(&mut self, tx: &mut Tx) -> bool {
        let Conversation::Chat(chat) = &self.conversation else {
            return false;
        };
        let talk = &chat.talk;
        let top = self.ends().place(&talk.session).map(|(key, _)| key);
        if self.message_nav.top == top {
            return false;
        }
        // A turn spans multiple rows (prompt, tools, text, footer). Follow the
        // prompt above the first visible row, including inside long replies.
        let active = top.as_ref().and_then(|key| {
            let rows = timeline::rows(self, talk);
            let mut current = None;
            for row in rows.iter() {
                if let RowContent::User { message, .. } = &row.content {
                    current = Some(*message);
                }
                if row.key == *key {
                    return current.or(Some(0));
                }
            }
            None
        });
        self.message_nav.top = top;
        if self.message_nav.active == active {
            return false;
        }
        self.message_nav.active = active;
        if let Some(index) = current_prompt(talk, active) {
            tx.scroll_into_view_in("message-nav", format!("prompt-mark-{index}"));
        }
        true
    }
}

fn current_prompt(talk: &Transcript, active: Option<usize>) -> Option<usize> {
    active.or_else(|| {
        talk.messages
            .iter()
            .rposition(|m| matches!(m, Message::User { .. }))
    })
}

fn excerpt(src: &str) -> String {
    let src: String = src.trim_start().chars().take(768).collect();
    Rendered::new(&src)
        .texts()
        .flat_map(str::split_whitespace)
        .collect::<Vec<_>>()
        .join(" ")
}

fn turn_preview(talk: &Transcript, index: usize) -> Option<(String, String)> {
    let Message::User { text, .. } = talk.messages.get(index)? else {
        return None;
    };
    let prompt = text.with_str(excerpt);
    let mut reply = String::new();
    for message in &talk.messages[index + 1..] {
        if matches!(message, Message::User { .. }) {
            break;
        }
        let Message::Assistant(message) = message else {
            continue;
        };
        for part in message.parts.iter() {
            if let Part::Text { text } = part {
                if !reply.is_empty() {
                    reply.push(' ');
                }
                reply.push_str(&text.with_str(excerpt));
                if reply.len() >= 512 {
                    break;
                }
            }
        }
        if reply.len() >= 512 {
            break;
        }
    }
    Some((
        if prompt.is_empty() {
            "Attachment".into()
        } else {
            prompt
        },
        reply,
    ))
}

pub fn tooltip(s: &Desktop) -> Option<El> {
    let (_, index) = s.message_nav.hovered?;
    let Conversation::Chat(chat) = &s.conversation else {
        return None;
    };
    let (prompt, reply) = turn_preview(&chat.talk, index)?;
    Some(
        col()
            .key("message-preview")
            .anchored_fit(
                format!("prompt-mark-{index}"),
                Side::Right,
                Align::Center,
                8.,
            )
            .anchored_round()
            .w(320.)
            .padding(12.)
            .gap(4.)
            .fill(PANEL)
            .radius(13.)
            .border(1., STROKE)
            .shadow(4., 12., Color::BLACK.alpha(0.25))
            .child(label(prompt, STRONG, INK).w_full().truncate())
            .children(
                (!reply.is_empty())
                    .then(|| label(reply, BODY, INK.alpha(0.86)).w_full().max_lines(3)),
            ),
    )
}

pub fn rail(s: &Desktop, talk: &Transcript) -> Option<El> {
    let active = current_prompt(talk, s.message_nav.active);
    let prompts = talk
        .messages
        .iter()
        .enumerate()
        .filter_map(|(i, m)| match m {
            Message::User { id, text } => Some((i, id, text)),
            _ => None,
        })
        .collect::<Vec<_>>();
    if prompts.len() < 2 {
        return None;
    }
    let marks = col()
        .key("message-nav")
        .w(20.)
        .max_h(240.)
        .scroll(ScrollSpec { stick_bottom: true })
        .children(
            prompts
                .into_iter()
                .enumerate()
                .map(|(n, (index, id, body))| {
                    let preview =
                        body.with_str(|v| v.trim_start().chars().take(100).collect::<String>());
                    let preview = preview.split_whitespace().collect::<Vec<_>>().join(" ");
                    let name = format!(
                        "{}  {}",
                        n + 1,
                        if preview.is_empty() {
                            "Attachment"
                        } else {
                            &preview
                        }
                    );
                    let target = if timeline::attachments::any(id) {
                        format!("ui-{id}")
                    } else {
                        format!("u-{id}/bubble")
                    };
                    let selected = Some(index) == active;
                    let width = match s.message_nav.hovered.map(|(i, _)| i.abs_diff(n)) {
                        Some(0) => 20.,
                        Some(1) => 15.,
                        Some(2) => 11.,
                        _ if selected => 10.,
                        _ => 8.,
                    };
                    el().key(format!("prompt-mark-{index}"))
                        .role("button")
                        .label(&name)
                        .on_hover_change(move |s: &mut Desktop, inside, _: &mut Tx| {
                            let hovered = &mut s.message_nav.hovered;
                            if inside {
                                *hovered = Some((n, index));
                            } else if *hovered == Some((n, index)) {
                                *hovered = None;
                            }
                        })
                        .size(20., 8.)
                        .shrink_by(0.)
                        .center()
                        .radius(3.)
                        .child(el().size(width, 2.).radius(1.).fill(
                            if selected || s.message_nav.hovered == Some((n, index)) {
                                INK
                            } else {
                                QUIET.alpha(0.65)
                            },
                        ))
                        .on_press(move |s: &mut Desktop, tx: &mut Tx| {
                            s.message_nav.hovered = None;
                            tx.scroll_key_to(target.clone(), 16.)
                        })
                }),
        );
    Some(
        col()
            .key("message-nav-overlay")
            .pin(Some(2.), Some(0.), None, Some(0.))
            .w(20.)
            .center()
            .paint_order(1)
            .child(marks),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn preview_only_shows_this_turns_visible_prose() {
        let talk = crate::transcript::from_snapshot(
            "preview",
            &json!({"messages":[
                {"role":"user","content":"Review **this**"},
                {"role":"assistant","reasoning":"internal","content":"**Done.**\n\nSee [results](https://example.com)."},
                {"role":"user","content":"Next"},
                {"role":"assistant","content":"Other answer"}
            ]}),
            None,
        );
        assert_eq!(
            turn_preview(&talk, 0),
            Some(("Review this".into(), "Done. See results.".into()))
        );
        assert_eq!(turn_preview(&talk, 1), None);
    }

    #[test]
    fn marks_skip_replies_and_internal_reports() {
        let talk = crate::transcript::from_snapshot(
            "nav",
            &json!({"messages":[
                {"role":"user","content":"First"},
                {"role":"assistant","content":"Reply"},
                {"role":"user","display_kind":"process_complete","content":"Finished"},
                {"role":"user","content":"Second"},
                {"role":"assistant","content":"Reply"}
            ]}),
            None,
        );
        assert_eq!(current_prompt(&talk, None), Some(2));
        assert_eq!(current_prompt(&talk, Some(0)), Some(0));
    }
}
