use crate::app::{Conversation, Desktop};
use opencode_kit::model::{Message, Part, Transcript};
use rune::{TextEdit, Tx};
use rune_kit::{
    markdown::{self, Case, Rendered},
    search::Fold,
};
use session_view::{TimelineHost, style::ACTIVE_KEY};
use std::collections::HashMap;
use std::ops::Range;

#[derive(Default)]
pub struct Find {
    pub open: bool,
    pub input: TextEdit,
    pub current: usize,
    pub total: usize,
    rows: HashMap<String, Row>,
    version: u64,
}

struct Row {
    start: usize,
    matches: Vec<Vec<Range<usize>>>,
}

type RowHits<'a> = (&'a [Vec<Range<usize>>], Option<usize>);

impl Find {
    pub fn hits(&self, key: &str) -> Option<RowHits<'_>> {
        let row = self.rows.get(key)?;
        let local = self
            .current
            .checked_sub(row.start)
            .filter(|i| *i < row.matches.len());
        Some((&row.matches, local))
    }

    pub fn version(&self, key: &str) -> u64 {
        if self.rows.contains_key(key) {
            self.version
        } else {
            0
        }
    }

    fn add(&mut self, key: String, matches: Vec<Vec<Range<usize>>>) {
        if !matches.is_empty() {
            let start = self.total;
            self.total += matches.len();
            self.rows.insert(key, Row { start, matches });
        }
    }

    fn scan(&mut self, talk: &Transcript) {
        self.rows.clear();
        self.total = 0;
        self.version += 1;
        let query = self.input.text.trim().to_owned();
        if query.is_empty() {
            return;
        }
        let fold = Fold::default();
        for message in talk.messages.iter() {
            match message {
                Message::User { id, text } => {
                    let body = text.as_cow();
                    let text = body.as_ref();
                    let ranges = if session_view::user_markdown::active_on(text) {
                        Rendered::new_with(text, session_view::user_markdown::DIALECT).find(
                            text,
                            &query,
                            Case::Folded(fold),
                        )
                    } else {
                        fold.find(text, &query)
                            .into_iter()
                            .map(|r| vec![r])
                            .collect()
                    };
                    self.add(format!("u-{id}"), ranges);
                }
                Message::Assistant(reply) => {
                    let texts = reply.parts.iter().filter_map(|part| match part {
                        Part::Text { text } => Some(text),
                        _ => None,
                    });
                    for (n, text) in texts.enumerate() {
                        self.add(
                            format!("t-{}-{n}", reply.id),
                            markdown::find(&text.as_cow(), &query, Case::Folded(fold)),
                        );
                    }
                }
                _ => {}
            }
        }
        self.current = self.current.min(self.total.saturating_sub(1));
    }

    fn step(&mut self, backwards: bool) {
        if self.total == 0 {
            return;
        }
        self.current = (self.current + if backwards { self.total - 1 } else { 1 }) % self.total;
        self.version += 1;
    }
}

impl Desktop {
    pub fn open_find(&mut self, tx: &mut Tx) {
        if matches!(self.conversation, Conversation::Chat(_)) {
            self.find.open = true;
            tx.focus("find-thread", true);
        }
    }

    pub fn close_find(&mut self, tx: &mut Tx) {
        self.find = Find::default();
        tx.focus("composer-input", false);
    }

    pub fn refresh_find(&mut self) {
        if self.find.open
            && let Conversation::Chat(chat) = &self.conversation
        {
            self.find.scan(&chat.talk);
        }
    }

    pub fn query_changed(&mut self, tx: &mut Tx) {
        self.find.current = 0;
        self.refresh_find();
        self.reveal_match(tx);
    }

    pub fn step_find(&mut self, backwards: bool, tx: &mut Tx) {
        self.find.step(backwards);
        self.reveal_match(tx);
    }

    fn reveal_match(&mut self, tx: &mut Tx) {
        let Some(key) = self.find.rows.iter().find_map(|(key, row)| {
            (row.start..row.start + row.matches.len())
                .contains(&self.find.current)
                .then(|| key.clone())
        }) else {
            return;
        };
        if let Some(id) = key.strip_prefix("u-") {
            self.expanded_mut().insert(session_view::fold::key(id));
        }
        if let Some(id) = self.active_session_id() {
            let scroll = format!("scroll-{id}");
            tx.scroll_center_in_instant(&scroll, &key);
            tx.scroll_center_in_instant(&scroll, ACTIVE_KEY);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn searches_rendered_text_and_wraps_in_both_directions() {
        let talk = crate::transcript::from_snapshot(
            "a",
            &serde_json::json!({
                "display_messages": [
                    {"role":"user","content":"Which bakery?"},
                    {"role":"assistant","content":"This **bakery** or that bakery."}
                ]
            }),
            None,
        );
        let mut find = Find {
            input: TextEdit::new("BAKERY"),
            ..Default::default()
        };
        find.scan(&talk);
        assert_eq!(find.total, 3);
        find.step(true);
        assert_eq!(find.current, 2);
        find.step(false);
        assert_eq!(find.current, 0);
        find.input = TextEdit::new("**");
        find.scan(&talk);
        assert_eq!(find.total, 0);
    }
}
