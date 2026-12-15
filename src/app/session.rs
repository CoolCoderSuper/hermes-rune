use super::{Chat, ContextUsage, Conversation, Desktop, Request, SidebarFlag, Turn};
use crate::chat_source::ChatSource;
use crate::gateway::text;
use crate::{sidebar_state, transcript};
use rune::Tx;
use serde_json::{Value, json};
use session_view::TimelineHost;

impl Chat {
    pub(super) fn matches_id(&self, id: &str) -> bool {
        self.runtime_id == id || self.stored_id == id
    }

    fn start_turn(&mut self, generation: Option<u64>, now: i64) {
        if generation == self.generation && matches!(self.turn, Turn::Running | Turn::Stopping) {
            return;
        }
        transcript::finish(&mut self.talk, now);
        self.input = false;
        self.streamed = false;
        self.generation = generation;
        self.turn = Turn::Running;
    }
}

impl Desktop {
    pub(super) fn snapshot(&mut self, opening: bool) {
        let Some(id) = self.active_session_id().map(str::to_owned) else {
            return;
        };
        self.request_snapshot(id, opening);
    }

    fn request_snapshot(&mut self, id: String, opening: bool) {
        if self.requests().any(
            |pending| matches!(pending, Request::Snapshot { requested, .. } if requested == &id),
        ) {
            return;
        }
        self.rpc(
            Request::Snapshot {
                requested: id.clone(),
                events: Vec::new(),
                opening,
            },
            "session.resume",
            json!({"session_id": id, "display_projection": true}),
        );
    }

    pub(super) fn open_snapshot(
        &mut self,
        result: &Value,
        requested: &str,
        opening: bool,
        tx: &mut Tx,
    ) {
        let runtime_id = text(result, "session_id");
        if runtime_id.is_empty() {
            self.error = Some("Hermes returned no chat ID.".into());
            return;
        }
        let stored = result["stored_session_id"]
            .as_str()
            .filter(|id| !id.is_empty())
            .unwrap_or(runtime_id);
        // A legacy row can resolve to a canonical owner. Keep one sidebar row and use that owner on reconnect.
        if !requested.is_empty()
            && requested != stored
            && let Some(row) = self
                .history
                .items
                .iter_mut()
                .find(|row| row.id == requested)
        {
            row.id = stored.into();
            self.history.aliases.insert(requested.into(), stored.into());
        }
        let generation = result["execution_generation"].as_u64();
        let source = if requested.is_empty() {
            ChatSource::desktop()
        } else {
            let reported =
                ChatSource::from_row(result).or_else(|| ChatSource::from_row(&result["info"]));
            reported
                .clone()
                .filter(|source| !source.is_generic_local())
                .or_else(|| {
                    self.history
                        .db
                        .as_ref()
                        .and_then(|db| sidebar_state::chat_source(db, stored))
                        .filter(|source| !source.is_generic_local())
                })
                .or_else(|| {
                    self.history
                        .items
                        .iter()
                        .find(|item| item.id == stored && item.source.is_known())
                        .map(|item| item.source.clone())
                })
                .or(reported)
                .unwrap_or_default()
        };
        let running = result["running"] == true;
        let epoch = text(result, "replay_epoch");
        let through = result["last_sequence"].as_u64().unwrap_or_default();
        let reported = ContextUsage::parse(&result["usage"])
            .or_else(|| ContextUsage::parse(&result["info"]["usage"]));
        let usage = reported.or_else(|| match &self.conversation {
            Conversation::Chat(chat) if chat.stored_id == stored && !opening => chat.usage,
            _ => None,
        });
        let prior = match &mut self.conversation {
            Conversation::Chat(chat)
                if chat.runtime_id == runtime_id
                    && chat.epoch == epoch
                    && chat.generation == generation
                    && matches!(chat.turn, Turn::Running | Turn::Stopping)
                    && running =>
            {
                Some(&mut **chat)
            }
            _ => None,
        };
        let preserve_stream = prior.as_ref().is_some_and(|previous| previous.streamed);
        let preserved_input = prior.as_ref().is_some_and(|previous| previous.input);
        let continuous = prior
            .as_ref()
            .is_some_and(|previous| previous.subscription.is_some());
        let last_seen = prior
            .as_ref()
            .filter(|_| preserve_stream)
            .map_or(0, |previous| previous.sequence);
        let mut chat = Chat {
            usage,
            stored_id: stored.into(),
            runtime_id: runtime_id.into(),
            source: source.clone(),
            subscription: result["subscription_id"].as_str().map(str::to_owned),
            epoch: epoch.into(),
            sequence: if preserve_stream && continuous {
                last_seen
            } else {
                through
            },
            generation,
            revision: result["revision"].as_u64().unwrap_or(0),
            input: false,
            streamed: preserve_stream,
            talk: if preserve_stream {
                let previous = prior.expect("stream belongs to this session");
                std::mem::take(&mut previous.talk)
            } else {
                transcript::from_snapshot(stored, result, self.profile_home.as_deref())
            },
            turn: if running { Turn::Running } else { Turn::Idle },
        };
        if running {
            chat.input = (preserve_stream && preserved_input)
                || transcript::contains_current_input(&chat.talk, &result["pending"], generation);
        }
        apply_pending(&mut chat, &result["pending"], self.wall_time);
        let replay = running
            && through > last_seen
            && (!preserve_stream || !continuous)
            && !self.requests().any(|request| {
                matches!(request, Request::Replay {session, generation: replay_generation, .. }
                    if session == runtime_id && Some(*replay_generation) == generation)
            });
        if replay && let Some(generation) = generation {
            self.rpc(Request::Replay { session: runtime_id.into(), generation, through, incoming: Vec::new() }, "session.events.since",
                json!({"session_id": runtime_id, "last_seen": last_seen, "replay_epoch": result["replay_epoch"]}));
        }
        if self.background_chats.remove(requested).is_some() {
            if running {
                self.background_chats
                    .insert(stored.to_owned(), Box::new(chat));
            } else {
                self.finish_background(stored, &chat);
            }
            return;
        }
        if opening {
            tx.scroll_to_bottom(format!("scroll-{stored}"));
        }
        self.selection.apply_info(&result["info"]);
        self.opening_talk = None;
        self.tasks
            .snapshot(runtime_id, stored, self.history.db.as_ref());
        self.conversation = Conversation::Chat(Box::new(chat));
        self.refresh_find();
        // Cold resumes can omit usage even when the gateway has a measured reading.
        // Supersede old requests so a late reply cannot replace a newer snapshot.
        self.pending
            .retain(|_, (_, op)| !matches!(op, Request::ContextBreakdown(_)));
        if !requested.is_empty() && reported.is_none() {
            self.rpc(
                Request::ContextBreakdown(runtime_id.into()),
                "session.context_breakdown",
                json!({"session_id": runtime_id}),
            );
        }
        self.prune_user_messages();
        if let Some(item) = self.history.items.iter_mut().find(|item| item.id == stored) {
            item.running = running;
            item.source = source;
            item.revision = result["revision"].as_u64().unwrap_or(item.revision);
        }
        self.permissions.clear();
        for request in result["open_requests"].as_array().into_iter().flatten() {
            self.server_request(request);
        }
    }

    pub(super) fn resume_stream(
        &mut self,
        session: &str,
        generation: u64,
        through: u64,
        replay: &Value,
        incoming: Vec<Value>,
    ) {
        let chat = match &mut self.conversation {
            Conversation::Chat(chat) if chat.runtime_id == session => Some(chat),
            _ => self
                .background_chats
                .values_mut()
                .find(|chat| chat.runtime_id == session),
        };
        if let Some(chat) = chat
            && chat.generation == Some(generation)
            && matches!(chat.turn, Turn::Running | Turn::Stopping)
        {
            for frame in replay.as_array().into_iter().flatten() {
                let params = frame.get("params").unwrap_or(frame);
                if params["execution_generation"].as_u64() == Some(generation)
                    && params["seq"].as_u64().is_some_and(|seq| seq <= through)
                {
                    apply_stream(chat, params, self.wall_time);
                }
            }
            for params in incoming {
                if let Some(seq) = params["seq"].as_u64() {
                    if seq <= through {
                        continue;
                    }
                    chat.sequence = chat.sequence.max(seq);
                }
                apply_stream(chat, &params, self.wall_time);
            }
        }
    }

    pub(super) fn event(&mut self, params: &Value, tx: &mut Tx) {
        let id = text(params, "session_id");
        let kind = text(params, "type");
        let data = &params["payload"];
        #[cfg(windows)]
        if matches!(kind, "preview.open" | "preview.close") {
            if self.runtime_id() == Some(id) {
                self.sync_browser_session();
                self.browser.agent_preview_event(kind, data);
            }
            return;
        }
        if kind == "session.title" {
            let stored = data["stored_session_id"].as_str().unwrap_or(id);
            if let Some(entry) = self.history.items.iter_mut().find(|row| row.id == stored)
                && let Some(title) = data["title"].as_str()
            {
                entry.title = title.into();
            }
        }
        let (chat, background) = match &mut self.conversation {
            Conversation::Chat(chat) if chat.matches_id(id) => (chat, false),
            _ => {
                let Some(chat) = self
                    .background_chats
                    .values_mut()
                    .find(|chat| chat.matches_id(id))
                else {
                    return;
                };
                (chat, true)
            }
        };
        let epoch = text(params, "replay_epoch");
        if kind == "session.replay_gap"
            || (!epoch.is_empty() && !chat.epoch.is_empty() && epoch != chat.epoch)
        {
            let stored = chat.stored_id.clone();
            chat.streamed = false;
            self.request_snapshot(stored, false);
            return;
        }
        if let Some(seq) = params["seq"].as_u64() {
            if seq <= chat.sequence {
                return;
            }
            chat.sequence = seq;
        }
        let generation = params["execution_generation"].as_u64();
        if generation.is_some() && generation < chat.generation {
            return;
        }
        if let Some(usage) = ContextUsage::parse(&data["usage"]) {
            if !background {
                self.pending
                    .retain(|_, (_, op)| !matches!(op, Request::ContextBreakdown(_)));
            }
            chat.usage = Some(usage);
        }
        if !background
            && matches!(
                kind,
                "message.start" | "subagent.start" | "subagent.complete"
            )
        {
            self.tasks.due = 0.0;
        }
        if !background && kind.starts_with("subagent.") {
            self.tasks.observe(kind, data);
        }
        let mut reorder = false;
        if let Some(entry) = self
            .history
            .items
            .iter_mut()
            .find(|row| row.id == chat.stored_id)
        {
            match kind {
                "message.start" => {
                    entry.running = true;
                    entry.activity = entry.activity.max(self.wall_time as f64 / 1000.0);
                    reorder = true;
                }
                "message.complete" => entry.running = false,
                "session.info" if data["running"] == true => entry.running = true,
                _ => {}
            }
        }
        let mut resync = false;
        let mut completed = None;
        match kind {
            "message.start" => chat.start_turn(generation, self.wall_time),
            "session.info" => {
                if let Some(revision) = data["revision"].as_u64() {
                    chat.revision = chat.revision.max(revision);
                }
                if !background {
                    self.selection.apply_info(data);
                }
                if data["running"] == true && !matches!(chat.turn, Turn::Running | Turn::Stopping) {
                    chat.turn = Turn::Running;
                    chat.input = false;
                    chat.streamed = false;
                }
                if let Some(generation) = data["execution_generation"].as_u64() {
                    chat.generation = Some(generation);
                }
                apply_pending(chat, &data["pending"], self.wall_time);
            }
            "message.complete" => {
                if matches!(chat.turn, Turn::Running | Turn::Starting) {
                    completed = Some(chat.stored_id.clone());
                }
                transcript::complete(&mut chat.talk, data, self.wall_time);
                chat.turn = Turn::Idle;
                chat.input = false;
                if background {
                    let stored = chat.stored_id.clone();
                    let chat = self.background_chats.remove(&stored).unwrap();
                    #[cfg(windows)]
                    if completed.is_some() {
                        self.notify_completion(&stored, data);
                    }
                    self.finish_background(&stored, &chat);
                    return;
                }
                self.permissions.clear();
                if let Some(error) = data["error"].as_str().filter(|error| !error.is_empty()) {
                    self.error = Some(error.into());
                }

                resync = true;
            }
            "transcript.changed" | "session.updated" if !background => {
                if kind == "session.updated"
                    && data["operation"] == "reasoning"
                    && data["status"] != "deferred"
                {
                    self.selection.next_effort = None;
                }
                if data["operation"] != "sidebar"
                    && !matches!(chat.turn, Turn::Running | Turn::Stopping)
                {
                    resync = true;
                }
            }
            "request.cancel" | "approval.cancelled" if !background => {
                let cancelled = data.get("request_ids").and_then(Value::as_array);
                self.permissions.retain(|pending| {
                    let id = pending.id.as_str().unwrap_or_default();
                    text(data, "id") != id
                        && text(data, "request_id") != id
                        && text(data, "request_id") != pending.request_id
                        && !cancelled.is_some_and(|ids| {
                            ids.iter()
                                .any(|value| value == id || value == &pending.request_id)
                        })
                });
            }
            "error" if !background => {
                if let Some(error) = data["message"].as_str().or_else(|| data["error"].as_str()) {
                    self.error = Some(error.into());
                }
            }
            _ => apply_stream(chat, params, self.wall_time),
        }
        if background {
            if reorder {
                self.sort_history();
            }
            return;
        }
        if self.find.open && !self.find.input.text.trim().is_empty() {
            if kind == "message.complete" {
                self.refresh_find();
            }
        } else {
            tx.follow_edge();
        }
        if reorder {
            self.sort_history();
        }
        if let Some(id) = completed {
            #[cfg(windows)]
            self.notify_completion(&id, data);
            if !self.focused {
                self.mark_background_reply(&id);
                self.unseen_reply = Some(id);
            } else if self
                .sidebar_flags(&id)
                .is_some_and(|flags| flags.unread_at(0.0) && flags.watermark != Some(0.0))
            {
                self.write_sidebar_flag(&id, SidebarFlag::Unread, false, true);
            }
        }
        if resync {
            self.snapshot(false);
            self.refresh_history();
        }
    }

    fn finish_background(&mut self, stored: &str, chat: &Chat) {
        self.prune_user_messages();
        if let Some(entry) = self.history.items.iter_mut().find(|row| row.id == stored) {
            entry.running = false;
            entry.stored = true;
        }
        self.mark_background_reply(stored);
        self.detach(chat);
        self.refresh_history();
    }
}
fn apply_pending(chat: &mut Chat, pending: &Value, now: i64) {
    let Some(pending) = pending.as_array() else {
        return;
    };
    if !chat.input
        && matches!(chat.turn, Turn::Running | Turn::Stopping)
        && let Some(input) = transcript::current_input(pending, chat.generation)
    {
        transcript::stream_user(&mut chat.talk, input, now);
        chat.input = true;
    }
}

fn apply_stream(chat: &mut Chat, params: &Value, now: i64) {
    let data = &params["payload"];
    match text(params, "type") {
        "message.delta" => {
            if let Some(chunk) = data["text"].as_str() {
                transcript::chunk(&mut chat.talk, chunk, false, now);
            }
            chat.streamed = true;
        }
        "reasoning.delta" => {
            transcript::chunk(&mut chat.talk, text(data, "text"), true, now);
            chat.streamed = true;
        }
        "tool.start" | "tool.complete" => {
            transcript::tool_event(&mut chat.talk, data, params["type"] == "tool.complete", now);
            chat.streamed = true;
        }
        _ => {}
    }
}
