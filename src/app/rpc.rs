use super::{
    ComposerDraft, ContextUsage, Conversation, Desktop, Link, ModelConfirmation, SidebarFlag, Turn,
    Uploaded,
};
use crate::gateway::{Outgoing, request, text};
use crate::model_options::{Catalog, Model, Speed};
use crate::sidebar_state::HistoryPage;
use crate::{sidebar_state, transcript};
use rune::Tx;
use serde_json::{Value, json};
use session_view::TimelineHost;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

pub(super) enum Request {
    Task(String, super::tasks::Action),
    Hello,
    ClarifyAnswer(uuid::Uuid),
    Describe,
    History {
        append: bool,
        query: String,
    },
    LiveHistory,
    PinnedHistory(String),
    Sidebar {
        id: String,
        flag: SidebarFlag,
        value: bool,
        retry: bool,
    },
    Create {
        draft: ComposerDraft,
    },
    TranscriptPreview(String),
    ContextBreakdown(String),
    Snapshot {
        requested: String,
        events: Vec<Value>,
        opening: bool,
    },
    Replay {
        session: String,
        generation: u64,
        through: u64,
        incoming: Vec<Value>,
    },
    Prompt {
        session: String,
        draft: ComposerDraft,
        steering_generation: Option<u64>,
    },
    UploadAttachment {
        session: String,
        draft: ComposerDraft,
        uploaded: Uploaded,
    },
    Interrupt {
        session: String,
    },
    Models {
        session: Option<String>,
    },
    ProfileEffort,
    ProfileSpeed,
    SwitchModel {
        session: String,
        model: Model,
    },
    SetEffort {
        session: String,
        effort: &'static str,
    },
    SetSpeed {
        speed: Speed,
        session: String,
    },
    #[cfg(windows)]
    VaultList(u64),
    #[cfg(windows)]
    VaultSources(u64),
    #[cfg(windows)]
    VaultUnlock(u64),
    #[cfg(windows)]
    VaultFill(String),
    Detach,
}

const REQUEST_TIMEOUT: f64 = 60.0;

impl Desktop {
    pub(super) fn check_deadlines(&mut self, tx: &mut Tx) -> bool {
        let handshake = matches!(self.link, Link::Connecting)
            .then_some(self.connecting_since + REQUEST_TIMEOUT);
        let Some(deadline) = self
            .pending
            .values()
            .map(|(due, _)| *due)
            .chain(handshake)
            .min_by(f64::total_cmp)
        else {
            return false;
        };
        if deadline > self.clock {
            tx.wake_after(Duration::from_secs_f64(deadline - self.clock));
            return false;
        }
        let expired: Vec<_> = self
            .pending
            .iter()
            .filter_map(|(&id, (due, _))| (*due <= self.clock).then_some(id))
            .collect();
        if handshake.is_some_and(|due| due <= self.clock)
            || expired
                .iter()
                .any(|id| matches!(self.pending[id].1, Request::Prompt { .. }))
        {
            // Reconcile an uncertain submission before allowing the user to send again.
            self.disconnect(
                "Hermes timed out. Reconnect and check the chat before sending again.".into(),
            );
        } else {
            for id in expired {
                if let Some((_, operation)) = self.pending.remove(&id) {
                    self.failed(operation, "Hermes did not respond within 60 seconds.");
                }
            }
        }
        true
    }

    pub(super) fn wire(&mut self, message: Value) {
        self.send_wire(message, None);
    }

    fn send_wire(&mut self, message: Value, image: Option<Arc<[u8]>>) {
        if !self
            .connection
            .as_ref()
            .is_some_and(|connection| connection.send(Outgoing { message, image }))
        {
            self.disconnect("The Hermes gateway disconnected. Reconnect to check the chat.".into());
        }
    }

    pub(super) fn rpc(&mut self, operation: Request, method: &str, params: Value) {
        self.rpc_with_image(operation, method, params, None);
    }

    pub(super) fn rpc_with_image(
        &mut self,
        operation: Request,
        method: &str,
        params: Value,
        image: Option<Arc<[u8]>>,
    ) {
        self.next_id += 1;
        let id = self.next_id;
        self.pending
            .insert(id, (self.clock + REQUEST_TIMEOUT, operation));
        self.send_wire(request(id, method, params), image);
    }

    pub(super) fn handle(&mut self, message: Value, tx: &mut Tx) {
        if message["method"] == "event" {
            let params = &message["params"];
            let kind = text(params, "type");
            match kind {
                "gateway.ready" if matches!(self.link, Link::Connecting) => self.rpc(Request::Hello, "client.hello", json!({
                    "capabilities": {"server_requests": true, "client": {"name": "hermes-rune", "version": env!("CARGO_PKG_VERSION"), "kind": "desktop"}}
                })),
                "sessions.changed" => self.refresh_history(),
                _ => {
                    if (text(params, "session_id").is_empty() || !self.defer_snapshot(&message))
                        && !self.defer_stream(params)
                    {
                        self.event(params, tx);
                    }
                }
            }
            return;
        }
        if message["method"].is_string() && message.get("id").is_some() {
            #[cfg(windows)]
            if matches!(
                message["method"].as_str(),
                Some("preview.act" | "preview.read")
            ) && let Some(waker) = self.waker.clone()
            {
                self.sync_browser_session();
                let params = &message["params"];
                let result = if params["action"] == "vault" {
                    self.browser.vault_request(&message, &waker)
                } else {
                    self.browser.agent_preview_request(&message, &waker)
                };
                if let Some(answer) = result {
                    self.wire(answer);
                }
                return;
            }
            if !self.defer_snapshot(&message) {
                self.server_request(&message);
            }
            return;
        }
        let Some((_, operation)) = message["id"]
            .as_u64()
            .and_then(|id| self.pending.remove(&id))
        else {
            return;
        };
        if let Some(error) = message["error"]["message"].as_str() {
            self.failed(operation, error);
            return;
        }
        self.result(operation, &message["result"], tx);
    }

    fn defer_snapshot(&mut self, message: &Value) -> bool {
        let event_session = text(&message["params"], "session_id");
        let active_runtime = self.runtime_id();
        let active = if let Some(chat) = self
            .background_chats
            .values()
            .find(|chat| chat.matches_id(event_session))
        {
            Some(chat.stored_id.clone())
        } else if active_runtime.is_some_and(|id| {
            !event_session.is_empty()
                && id != event_session
                && self.active_session_id() != Some(event_session)
        }) {
            return false;
        } else {
            self.active_session_id().map(str::to_owned)
        };
        if let Some(Request::Snapshot { events, .. }) = self
            .pending
            .values_mut()
            .map(|(_, op)| op)
            .find(|operation| {
                matches!(operation, Request::Snapshot { requested, .. }
                if active.as_deref() == Some(requested))
            })
        {
            events.push(message.clone());
            true
        } else {
            false
        }
    }

    fn defer_stream(&mut self, params: &Value) -> bool {
        if !matches!(
            text(params, "type"),
            "message.delta" | "reasoning.delta" | "tool.start" | "tool.complete"
        ) {
            return false;
        }
        for request in self.pending.values_mut().map(|(_, op)| op) {
            if let Request::Replay {
                session,
                generation,
                incoming,
                ..
            } = request
                && session == text(params, "session_id")
                && params["execution_generation"].as_u64() == Some(*generation)
            {
                incoming.push(params.clone());
                return true;
            }
        }
        false
    }

    fn result(&mut self, operation: Request, result: &Value, tx: &mut Tx) {
        match operation {
            Request::ClarifyAnswer(key) => self.prompts.retain(|prompt| prompt.key != key),
            Request::Task(session, action) => self.task_result(session, action, Ok(result)),
            #[cfg(windows)]
            Request::VaultList(request) => self.browser.vault_list(request, Some(result)),
            #[cfg(windows)]
            Request::VaultSources(request) => self.browser.vault_sources(request, result),
            #[cfg(windows)]
            Request::VaultUnlock(request) => {
                if let Some(request) = self
                    .browser
                    .finish_vault_unlock(request, result["unlocked"] == true)
                {
                    self.load_browser_vault(request);
                }
            }
            #[cfg(windows)]
            Request::VaultFill(target) => {
                self.browser.finish_fill(&target, result["success"] == true);
            }
            Request::Hello | Request::Describe => {
                let profile = result["profile_id"]
                    .as_str()
                    .map(Path::new)
                    .filter(|path| path.is_absolute())
                    .map(Path::to_path_buf);
                if profile.is_none() && matches!(operation, Request::Hello) {
                    self.rpc(Request::Describe, "runtime.describe", json!({}));
                    return;
                }
                let profile = profile.map(|path| path.canonicalize().unwrap_or(path));
                if self.profile_home.is_some() && self.profile_home != profile {
                    self.switch_draft("");
                    self.leave();
                    self.history = Default::default();
                    self.update_badge();
                }
                self.set_profile(profile);
                self.history.db = sidebar_state::open(self.profile_home.as_deref());
                self.connected();
            }
            Request::History { append, query } => {
                if self.history.search.text.trim() == query {
                    self.receive_history(HistoryPage::from_gateway(result), append);
                } else {
                    self.history.loading = false;
                    self.history.dirty = false;
                    self.history(false);
                }
            }
            Request::LiveHistory => {
                self.merge_history(HistoryPage::from_gateway(result).rows, true, false);
                if !self.history.local && self.history.query.is_empty() {
                    self.load_pinned_history();
                }
            }
            Request::PinnedHistory(id) => self.receive_pinned(id, result),
            Request::Sidebar {
                id, flag, value, ..
            } => {
                if let Some(item) = self.history.items.iter_mut().find(|item| item.id == id) {
                    match flag {
                        SidebarFlag::Pinned => item.pinned = value,
                        SidebarFlag::Unread => item.unread = value,
                    }
                    item.revision = result["revision"].as_u64().unwrap_or(item.revision);
                }
                if let Conversation::Chat(chat) = &mut self.conversation
                    && chat.stored_id == id
                    && let Some(revision) = result["revision"].as_u64()
                {
                    chat.revision = chat.revision.max(revision);
                }
                self.sort_history();
                self.update_unread();
            }
            Request::ContextBreakdown(session) => {
                if let Conversation::Chat(chat) = &mut self.conversation
                    && chat.runtime_id == session
                    && let Some(usage) = ContextUsage::parse(result)
                {
                    chat.usage = Some(usage);
                }
            }
            Request::TranscriptPreview(id) => {
                if matches!(&self.conversation, Conversation::Opening(requested) if requested == &id)
                    && result["rows"]
                        .as_array()
                        .is_some_and(|rows| !rows.is_empty())
                {
                    self.opening_talk = Some(transcript::from_snapshot(
                        &id,
                        &json!({ "display_messages": result["rows"] }),
                        self.profile_home.as_deref(),
                    ));
                    tx.scroll_to_bottom(format!("scroll-{id}"));
                }
            }
            Request::Create { draft } => self.created(draft, result, tx),
            Request::Snapshot {
                requested,
                events,
                opening,
            } => {
                if self.active_session_id() != Some(&requested)
                    && !self.background_chats.contains_key(&requested)
                {
                    if let (Some(session), Some(subscription)) = (
                        result["session_id"].as_str(),
                        result["subscription_id"].as_str(),
                    ) {
                        self.rpc(
                            Request::Detach,
                            "session.detach",
                            json!({"session_id":session,"subscription_id":subscription}),
                        );
                    }
                    return;
                }
                if text(result, "session_id").is_empty() {
                    self.failed(
                        Request::Snapshot {
                            requested,
                            events,
                            opening,
                        },
                        "Hermes returned no chat ID.",
                    );
                    return;
                }
                self.open_snapshot(result, &requested, opening, tx);
                for event in events {
                    self.handle(event, tx);
                }
            }
            Request::Replay {
                session,
                generation,
                through,
                incoming,
            } => {
                self.resume_stream(&session, generation, through, &result["events"], incoming);
            }
            Request::Prompt {
                session,
                draft,
                steering_generation,
            } if self.runtime_id() == Some(&session) => {
                self.prompt_result(draft, steering_generation, result, tx);
            }
            Request::UploadAttachment {
                session,
                draft,
                uploaded,
            } => {
                self.attachment_result(session, draft, uploaded, result);
            }
            Request::Interrupt { session } if self.runtime_id() == Some(&session) => {
                self.snapshot(false)
            }
            Request::Models { session } if self.runtime_id() == session.as_deref() => {
                self.selection.catalog = Some(Catalog::from_gateway(result));
                if self.models().is_empty() && self.selection.picker {
                    self.selection.picker = false;
                    self.error = Some("Hermes returned no available models.".into());
                }
            }
            Request::ProfileEffort => {
                let effort = text(result, "value").trim().to_ascii_lowercase();
                self.selection.profile_effort = (!effort.is_empty()).then_some(effort);
            }
            Request::ProfileSpeed => {
                self.selection.profile_speed = Some(Speed::from_gateway(text(result, "value")))
            }
            Request::SwitchModel { session, model } if self.runtime_id() == Some(&session) => {
                if (result["confirm_required"] == true
                    || result["status"] == "confirmation_required")
                    && let Some(token) = result["confirm"].as_str()
                {
                    self.selection.confirmation = Some(ModelConfirmation {
                        model,
                        token: token.into(),
                        message: result["confirm_message"]
                            .as_str()
                            .unwrap_or("Change the model for this chat?")
                            .into(),
                    });
                } else {
                    self.snapshot(false);
                }
            }
            Request::SetEffort { session, effort } if self.runtime_id() == Some(&session) => {
                self.selection.next_effort = (result["status"] == "deferred").then_some(effort);
                self.snapshot(false);
            }
            Request::SetSpeed { session, speed } if self.runtime_id() == Some(&session) => {
                self.selection.speed = result["value"].as_str().map_or(speed, Speed::from_gateway);
            }
            _ => {}
        }
    }

    fn failed(&mut self, operation: Request, error: &str) {
        match operation {
            Request::ClarifyAnswer(key) if !self.prompts.iter().any(|prompt| prompt.key == key) => {
                return;
            }
            Request::Task(session, action) => return self.task_result(session, action, Err(error)),
            #[cfg(windows)]
            Request::VaultList(request) => self.browser.vault_list(request, None),
            #[cfg(windows)]
            Request::VaultSources(_) => {}
            #[cfg(windows)]
            Request::VaultUnlock(request) => {
                self.browser.finish_vault_unlock(request, false);
            }
            #[cfg(windows)]
            Request::VaultFill(target) => self.browser.finish_fill(&target, false),
            Request::Hello => {
                self.disconnect(error.into());
                return;
            }
            Request::Describe => {
                self.connected();
                return;
            }
            Request::TranscriptPreview(_) | Request::ContextBreakdown(_) => return,
            Request::History { .. } => self.history.loading = false,
            Request::Sidebar {
                id,
                flag,
                value,
                retry: true,
            } if error.contains("revision_conflict") => {
                self.write_sidebar_flag(&id, flag, value, false);
                return;
            }
            Request::Prompt {
                draft,
                steering_generation,
                ..
            } => {
                self.restore_draft(draft);
                if steering_generation.is_some() {
                    self.snapshot(false);
                } else if let Conversation::Chat(chat) = &mut self.conversation
                    && matches!(chat.turn, Turn::Starting)
                {
                    chat.turn = Turn::Idle;
                }
            }
            Request::Create { draft } | Request::UploadAttachment { draft, .. } => {
                self.restore_draft(draft)
            }
            Request::Snapshot { requested, .. } if self.active_session_id() != Some(&requested) => {
                if let Some(chat) = self.background_chats.remove(&requested) {
                    self.detach(&chat);
                    self.live_history();
                }
                return;
            }
            Request::Snapshot { opening: true, .. }
                if matches!(self.conversation, Conversation::Opening(_)) =>
            {
                self.opening_talk = None;
                self.switch_draft("");
                self.conversation = Conversation::Draft;
            }
            Request::Interrupt { .. } => {
                self.snapshot(false);
            }
            Request::SwitchModel { .. } | Request::SetEffort { .. } => {
                self.snapshot(false);
            }
            Request::Models { .. } => {
                self.selection.picker = false;
                if !self.catalog_loaded() {
                    self.selection.effort_picker = false;
                }
            }
            Request::ProfileEffort | Request::ProfileSpeed => return,
            Request::Replay {
                session,
                generation,
                through,
                incoming,
            } => {
                self.resume_stream(&session, generation, through, &Value::Null, incoming);
                return;
            }
            Request::Detach | Request::LiveHistory | Request::PinnedHistory(_) => return,
            _ => {}
        }
        self.error = Some(error.into());
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use crate::gateway::Connection;
    use rune::TextEdit;

    #[test]
    fn timeout_restores_upload_but_never_resends_an_unacknowledged_prompt() {
        for is_upload in [true, false] {
            let mut app = Desktop::new();
            let (connection, commands) = Connection::for_test();
            app.connection = Some(connection);
            app.link = Link::Connected;
            let draft = ComposerDraft {
                edit: TextEdit::new("hello"),
                ..Default::default()
            };
            let operation = if is_upload {
                Request::UploadAttachment {
                    session: "s".into(),
                    draft,
                    uploaded: Uploaded::default(),
                }
            } else {
                Request::Prompt {
                    session: "s".into(),
                    draft,
                    steering_generation: None,
                }
            };
            app.rpc(operation, "test", json!({}));
            assert!(app.switching_blocked());
            app.clock = 61.;
            assert!(app.check_deadlines(&mut Tx::default()));
            assert!(!app.switching_blocked());
            assert_eq!(matches!(app.link, Link::Offline(_)), !is_upload);
            assert_eq!(app.draft.has_content(), is_upload);
            assert_eq!(commands.try_iter().count(), 1);
        }
    }

    #[test]
    fn disconnect_recovers_a_draft_during_creation() {
        let mut app = Desktop::new();
        app.pending.insert(
            1,
            (
                60.0,
                Request::Create {
                    draft: ComposerDraft {
                        edit: TextEdit::new("unsent"),
                        ..Default::default()
                    },
                },
            ),
        );
        app.disconnect("closed".into());
        assert_eq!(app.draft.edit.text, "unsent");
        assert!(app.pending.is_empty());
    }

    #[test]
    fn selecting_or_focusing_an_undrawn_reply_does_not_read_it() {
        let mut app = Desktop::new();
        let (connection, commands) = Connection::for_test();
        app.connection = Some(connection);
        app.link = Link::Connected;
        let mut tx = Tx::default();
        app.history.items.push(super::super::HistoryItem {
            id: "a".into(),
            unread: true,
            ..Default::default()
        });
        app.select("a");
        assert!(
            commands
                .try_iter()
                .all(|cmd| cmd.encode()["method"] != "session.mutate")
        );
        app.pending.clear();
        app.open_snapshot(
            &json!({"session_id":"a", "subscription_id":"sub", "messages":[
            {"role":"assistant","content":"Unread reply"}
        ],"usage":{"context_used":1,"context_max":2}}),
            "a",
            true,
            &mut tx,
        );
        app.clock = 1.0;
        app.window_focus(false, &mut tx);
        app.read_visible_reply(&mut tx);
        app.window_focus(true, &mut tx);
        app.read_visible_reply(&mut tx);
        assert!(app.pending_read.is_some());
        assert!(
            commands
                .try_iter()
                .all(|cmd| cmd.encode()["method"] != "session.mutate")
        );
        app.set_sidebar_flag("a", SidebarFlag::Unread, true);
        assert!(app.pending_read.is_none());
    }

    #[test]
    fn background_gap_recovers_without_changing_the_active_chat() {
        let mut app = Desktop::new();
        let (connection, commands) = Connection::for_test();
        app.connection = Some(connection);
        app.link = Link::Connected;
        let mut tx = Tx::default();
        let mut snapshot = json!({"session_id":"a","subscription_id":"one","running":true,
            "execution_generation":1,"replay_epoch":"old","usage":{"context_used":1,"context_max":10}});
        app.open_snapshot(&snapshot, "a", true, &mut tx);
        app.leave();
        app.open_snapshot(
            &json!({"session_id":"b","usage":{"context_used":1,"context_max":10}}),
            "b",
            true,
            &mut tx,
        );
        app.event(
            &json!({"session_id":"a","type":"session.replay_gap"}),
            &mut tx,
        );
        let resume = commands.try_recv().unwrap().encode();
        assert_eq!(resume["method"], "session.resume");
        assert_eq!(resume["params"]["session_id"], "a");
        app.handle(json!({"method":"event","params":{"session_id":"a","type":"message.delta","payload":{"text":"new"},"seq":2,"replay_epoch":"new"}}),&mut tx);
        snapshot["replay_epoch"] = json!("new");
        app.handle(json!({"id":resume["id"],"result":snapshot}), &mut tx);
        assert_eq!(app.runtime_id(), Some("b"));
        assert_eq!(app.background_chats["a"].sequence, 2);
        assert!(app.background_chats["a"].streamed);
        app.event(
            &json!({"session_id":"a","type":"message.start","execution_generation":1,"seq":3}),
            &mut tx,
        );
        assert!(app.background_chats["a"].streamed);
    }
}
