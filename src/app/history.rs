use super::{
    Conversation, Desktop, HistoryItem, HistoryMenu, LIVE_HISTORY_INTERVAL, Link, Request,
    SidebarFlag, Turn,
};
use crate::chat_source::ChatSource;
use crate::sidebar_state;
use crate::sidebar_state::{HistoryPage, HistoryRow};
use rune::{TextEdit, Tx};
use serde_json::{Value, json};
use session_view::TimelineHost;
use std::collections::{HashMap, HashSet};
use std::time::Duration;
use uuid::Uuid;
#[derive(Default)]
pub struct History {
    pub items: Vec<HistoryItem>,
    pub cursor: Option<String>,
    pub loading: bool,
    pub(super) aliases: HashMap<String, String>,
    pub(super) dirty: bool,
    pub(super) query: String,
    pub(super) live_due: f64,
    pub menu: Option<HistoryMenu>,
    pub(super) local: bool,
    pub(super) db: Option<rusqlite::Connection>,
    pub search: TextEdit,
    pub(super) search_due: Option<f64>,
    pub unread_count: usize,
    pub unread_only: bool,
    pub(super) pin_lookup_results: HashMap<String, Option<String>>,
    pub(super) retry: Option<(f64, bool)>,
}

impl History {
    pub(super) fn disconnect(&mut self) {
        self.db = None;
        self.local = false;
        self.aliases.clear();
        self.loading = false;
        self.retry = None;
        self.pin_lookup_results.clear();
        self.menu = None;
    }
}

impl Desktop {
    pub(super) fn record_new_chat(&mut self, prompt: &str, revision: u64) {
        let Some(id) = self.active_session_id() else {
            return;
        };
        let title = prompt
            .trim()
            .lines()
            .next()
            .unwrap_or("Attachment")
            .chars()
            .take(70)
            .collect();
        self.history.items.insert(
            0,
            HistoryItem {
                id: id.into(),
                title,
                source: ChatSource::desktop(),
                activity: self.wall_time as f64 / 1000.0,
                live: true,
                revision,
                ..Default::default()
            },
        );
        self.sort_history();
    }

    pub fn toggle_unread(&mut self, tx: &mut Tx) {
        self.sidebar = true;
        self.history.unread_only = !self.history.unread_only;
        self.history.menu = None;
        tx.scroll_to_y("history-scroll", 0.0);
        self.refresh_history();
    }

    pub fn history(&mut self, append: bool) {
        if self.history.loading {
            self.history.retry = None;
            self.history.dirty = true;
            return;
        }
        self.history.retry = None;
        let query = self.history.search.text.trim().to_owned();
        let append = append && self.history.query == query;
        let offset = if append {
            self.history
                .cursor
                .as_deref()
                .and_then(|cursor| cursor.strip_prefix("local:"))
                .and_then(|offset| offset.parse().ok())
        } else {
            Some(0)
        };
        if let (Some(offset), Some(db)) = (offset, self.history.db.as_ref()) {
            match sidebar_state::history_page(db, &query, offset, self.history.unread_only) {
                Ok(page) => {
                    self.history.local = true;
                    self.history.query = query;
                    self.receive_history(page, append);
                    return;
                }
                Err(error) if self.history.local => {
                    if matches!(
                        error.sqlite_error_code(),
                        Some(
                            rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked
                        )
                    ) {
                        self.history.retry = Some((self.clock + 0.5, append));
                    } else {
                        self.error = Some(format!("Could not read local history. {error}"));
                    }
                    return;
                }
                Err(_) => {} // Older database schemas use the gateway picker.
            }
        }
        if !matches!(self.link, Link::Connected) {
            return;
        }
        let mut params = json!({"scope": "stored", "limit": 30, "picker": true});
        if !query.is_empty() {
            params["query"] = json!(query);
        }
        if append {
            let Some(cursor) = &self.history.cursor else {
                return;
            };
            params["cursor"] = json!(cursor);
        }
        self.history.loading = true;
        self.history.query.clone_from(&query);
        self.rpc(Request::History { append, query }, "session.list", params);
        if !append {
            self.live_history();
        }
    }

    pub(super) fn live_history(&mut self) {
        self.history.live_due = self.clock + LIVE_HISTORY_INTERVAL.as_secs_f64();
        if !self
            .requests()
            .any(|request| matches!(request, Request::LiveHistory))
        {
            self.rpc(
                Request::LiveHistory,
                "session.list",
                json!({"scope": "live", "limit": 200, "picker": !self.history.local}),
            );
        }
    }

    pub fn set_sidebar_flag(&mut self, id: &str, flag: SidebarFlag, value: bool) {
        self.history.menu = None;
        if flag == SidebarFlag::Unread && self.active_session_id() == Some(id) {
            self.pending_read = None;
            self.unseen_reply = None;
        }
        self.write_sidebar_flag(id, flag, value, true);
    }

    pub(super) fn write_sidebar_flag(
        &mut self,
        id: &str,
        flag: SidebarFlag,
        value: bool,
        retry: bool,
    ) {
        if !matches!(self.link, Link::Connected) || self.requests().any(|pending| {
            matches!(pending, Request::Sidebar { id: target, flag: pending_flag, value: pending_value, .. }
                if target == id && *pending_flag == flag && *pending_value == value)
        }) {
            return;
        }
        let revision = self
            .sidebar_flags(id)
            .map(|flags| flags.revision)
            .or_else(|| {
                self.history
                    .items
                    .iter()
                    .find(|item| item.id == id)
                    .map(|item| item.revision)
            })
            .unwrap_or(0);
        self.send_sidebar_flag(id, flag, value, retry, revision);
    }

    fn send_sidebar_flag(
        &mut self,
        id: &str,
        flag: SidebarFlag,
        value: bool,
        retry: bool,
        revision: u64,
    ) {
        self.rpc(
            Request::Sidebar { id: id.into(), flag, value, retry },
            "session.mutate",
            json!({
                "session_id": id, "request_id": Uuid::new_v4().to_string(),
                "expected_revision": revision, "operation": "sidebar", "payload": { (flag.key()): value }
            }),
        );
    }

    pub(super) fn update_unread(&mut self) {
        let count = self
            .history
            .db
            .as_ref()
            .and_then(sidebar_state::unread_count)
            .unwrap_or_else(|| self.history.items.iter().filter(|item| item.unread).count());
        if self.history.unread_count != count {
            self.history.unread_count = count;
            self.update_badge();
        }
    }

    pub(super) fn reply_visible(&self, id: &str) -> bool {
        self.focused
            && self.active_session_id() == Some(id)
            && self.ends().at_end(id)
            && !self.ends().due(id)
            && self.ends().recall.marks(id).tail_in_overscan(0.0, -2.0)
    }

    pub(super) fn read_visible_reply(&mut self, tx: &mut Tx) {
        let Some((id, after)) = self.pending_read.as_ref() else {
            return;
        };
        if self.clock < *after {
            tx.wake_after(Duration::from_millis(160));
            return;
        }
        let Conversation::Chat(chat) = &self.conversation else {
            return;
        };
        if chat.stored_id != *id
            || chat.subscription.is_none()
            || chat.talk.messages.is_empty()
            || !self.reply_visible(id)
            || self.requests().any(|r| match r {
                Request::Snapshot { requested, .. } => requested == id,
                Request::Sidebar { id: target, .. } => target == id,
                _ => false,
            })
        {
            return;
        }
        let flags = self.sidebar_flags(id);
        let item = self.history.items.iter().find(|item| item.id == *id);
        let unread = flags.as_ref().map_or_else(
            || item.is_some_and(|item| item.unread),
            |flags| {
                flags.unread_at(item.map_or(0.0, |item| item.listed_activity))
                    && flags.revision <= chat.revision
            },
        );
        let revision = flags.map_or(chat.revision, |flags| flags.revision);
        let id = id.clone();
        self.pending_read = None;
        self.unseen_reply = None;
        if unread {
            // A newer revision could include a message the user has never seen.
            self.send_sidebar_flag(&id, SidebarFlag::Unread, false, false, revision);
        }
    }

    pub(super) fn sidebar_flags(&self, id: &str) -> Option<sidebar_state::Flags> {
        sidebar_state::flags(self.history.db.as_ref()?, id)
    }

    pub(super) fn mark_background_reply(&mut self, id: &str) {
        // A tracked chat already derives unread from shared activity and its read
        // watermark. Only seed an explicit flag when there is no watermark yet.
        if !self
            .sidebar_flags(id)
            .is_some_and(|flags| flags.watermark.is_some())
        {
            self.write_sidebar_flag(id, SidebarFlag::Unread, true, true);
        }
    }

    pub fn search_history(&mut self, tx: &mut Tx) {
        self.history.search_due = Some(self.clock + 0.22);
        tx.scroll_to_y("history-scroll", 0.0);
        tx.wake_after(Duration::from_millis(220));
    }

    pub(super) fn refresh_history(&mut self) {
        if self.history.loading {
            self.history.dirty = true;
        } else {
            self.history(false);
        }
    }

    pub(super) fn receive_history(&mut self, result: HistoryPage, append: bool) {
        self.history.loading = false;
        self.history.cursor = result.cursor;
        self.merge_history(result.rows, false, append);
        if !self.history.local && !append && self.history.query.is_empty() {
            self.load_pinned_history();
        }
        if std::mem::take(&mut self.history.dirty) {
            self.history(false);
        }
    }

    pub(super) fn receive_pinned(&mut self, id: String, result: &Value) {
        let rows = result["sessions"].as_array().map_or(&[][..], Vec::as_slice);
        let row = rows
            .iter()
            .find(|row| row["id"] == id || row["session_id"] == id || row["resolved_id"] == id)
            .or_else(|| {
                // A pinned compression segment can be listed under its conversation's owner.
                (rows.len() == 1 && rows[0]["pinned"] == true).then(|| &rows[0])
            });
        let row = row.and_then(HistoryRow::from_gateway);
        self.history
            .pin_lookup_results
            .insert(id, row.as_ref().map(|row| row.id.clone()));
        if let Some(row) = row {
            self.merge_history(vec![row], false, true);
        }
    }

    pub(super) fn load_pinned_history(&mut self) {
        let Some(pins) = self.history.db.as_ref().and_then(sidebar_state::pinned_ids) else {
            return;
        };
        self.history
            .pin_lookup_results
            .retain(|id, _| pins.contains(id));
        for id in pins {
            let display_id = match self.history.pin_lookup_results.get(&id) {
                Some(None) => continue,
                Some(Some(display_id)) => display_id,
                None => &id,
            };
            if self.history.items.iter().all(|item| item.id != *display_id)
                && self.requests().all(
                    |request| !matches!(request, Request::PinnedHistory(pending) if pending == &id),
                )
            {
                self.rpc(
                    Request::PinnedHistory(id.clone()),
                    "session.list",
                    json!({"scope": "stored", "picker": true, "limit": 5, "query": id}),
                );
            }
        }
    }

    pub(super) fn merge_history(&mut self, rows: Vec<HistoryRow>, live: bool, append: bool) {
        if self.history.db.is_none() {
            self.history.db = sidebar_state::open(self.profile_home.as_deref());
        }
        let mut index: HashMap<_, _> = self
            .history
            .items
            .iter()
            .enumerate()
            .map(|(i, item)| (item.id.clone(), i))
            .collect();
        let metadata = if let Some(db) = &self.history.db
            && (live || !self.history.local)
        {
            let mut ids: HashSet<_> = rows
                .iter()
                .map(|r| self.history.aliases.get(&r.id).unwrap_or(&r.id).as_str())
                .collect();
            if live {
                ids.extend(index.keys().map(String::as_str));
            }
            sidebar_state::metadata(db, &ids).unwrap_or_else(|error| {
                if matches!(
                    error.sqlite_error_code(),
                    Some(rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked)
                ) {
                    self.history.live_due = self.clock + 0.5;
                } else {
                    self.error = Some(format!("Sidebar metadata unavailable. {error}"));
                }
                HashMap::new()
            })
        } else {
            HashMap::new()
        };
        let page: Vec<_> = rows
            .into_iter()
            .filter_map(|row| {
                let listed_id = row.id.as_str();
                let id = self
                    .history
                    .aliases
                    .get(listed_id)
                    .map_or(listed_id, String::as_str);
                let previous = index.get(id).map(|&i| &self.history.items[i]);
                if live && row.empty && !row.running && self.active_session_id() != Some(id) {
                    return None;
                }
                let listed_activity = row
                    .activity
                    .or_else(|| previous.map(|entry| entry.listed_activity))
                    .unwrap_or_default();
                let has_running_subscription = self
                    .background_chats
                    .get(id)
                    .or_else(|| match &self.conversation {
                        Conversation::Chat(chat) if chat.stored_id == id => Some(chat),
                        _ => None,
                    })
                    .is_some_and(|chat| {
                        matches!(chat.turn, Turn::Running | Turn::Stopping)
                            && chat.subscription.is_some()
                    });
                let info = metadata.get(id);
                let flags = info.map(|(flags, _)| flags);
                let source = row
                    .source
                    .as_ref()
                    .filter(|source| !source.is_generic_local())
                    .or_else(|| {
                        previous
                            .filter(|entry| entry.source.is_known())
                            .map(|entry| &entry.source)
                    })
                    .or_else(|| info.and_then(|(_, source)| source.as_ref()))
                    .or(row.source.as_ref())
                    .cloned()
                    .unwrap_or_default();
                Some(HistoryItem {
                    id: id.into(),
                    source,
                    live: live || previous.is_some_and(|entry| entry.live),
                    stored: !live || previous.is_some_and(|entry| entry.stored),
                    running: if live {
                        row.running || has_running_subscription
                    } else {
                        previous.is_some_and(|entry| entry.running)
                    },
                    pinned: flags
                        .map(|flags| flags.pinned)
                        .or(row.pinned)
                        .unwrap_or_else(|| previous.is_some_and(|entry| entry.pinned)),
                    unread: flags
                        .map(|flags| flags.unread_at(listed_activity))
                        .or(row.unread)
                        .unwrap_or_else(|| previous.is_some_and(|entry| entry.unread)),
                    revision: flags
                        .map(|flags| flags.revision)
                        .or(row.revision)
                        .unwrap_or_else(|| previous.map_or(0, |entry| entry.revision)),
                    activity: flags
                        .map(|flags| flags.activity)
                        .or(row.activity)
                        .or(row.started)
                        .unwrap_or_default()
                        .max(listed_activity)
                        .max(previous.map_or(0.0, |entry| entry.activity)),
                    listed_activity,
                    title: row
                        .title
                        .as_deref()
                        .filter(|title| !title.trim().is_empty())
                        .or_else(|| previous.map(|entry| entry.title.as_str()))
                        .unwrap_or("Untitled chat")
                        .into(),
                })
            })
            .collect();
        let active = self.active_session_id().map(str::to_owned);
        let listed: HashSet<_> = page.iter().map(|row| row.id.clone()).collect();
        if live {
            for item in &mut self.history.items {
                if listed.contains(&item.id) {
                    continue;
                }
                item.live = false;
                if item.running
                    && !self.background_chats.contains_key(&item.id)
                    && active.as_deref() != Some(&item.id)
                {
                    item.running = false;
                    item.stored = true;
                }
                if let Some((flags, _)) = metadata.get(&item.id) {
                    item.pinned = flags.pinned;
                    item.unread = flags.unread_at(item.listed_activity);
                    item.revision = flags.revision;
                }
            }
        } else if !append {
            for item in &mut self.history.items {
                item.stored = false;
            }
        }
        for row in page {
            if let Some(&i) = index.get(&row.id) {
                let previous = &mut self.history.items[i];
                let mut row = row;
                row.stored |= live && previous.running && !row.running;
                *previous = row;
            } else {
                index.insert(row.id.clone(), self.history.items.len());
                self.history.items.push(row);
            }
        }
        self.history.items.retain(|item| {
            item.stored
                || item.live
                || item.pinned
                || item.unread
                || active.as_deref() == Some(&item.id)
        });
        self.sort_history();
        self.update_unread();
        if let Conversation::Chat(chat) = &mut self.conversation
            && let Some(row) = self
                .history
                .items
                .iter()
                .find(|row| row.id == chat.stored_id)
            && row.source.is_known()
            && row.source != chat.source
        {
            chat.source = row.source.clone();
            self.send_confirmation = None;
        }
    }

    pub(super) fn sort_history(&mut self) {
        self.history.items.sort_by(|one, two| {
            two.pinned
                .cmp(&one.pinned)
                .then_with(|| two.activity.total_cmp(&one.activity))
        });
    }
}
