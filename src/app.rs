mod attachments;
mod composer;
mod drafts;
mod history;
mod models;
mod rpc;
mod session;
pub mod tasks;

use rpc::Request;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use opencode_kit::model::{Attachment, Message, Transcript, retain_user_messages};
use rune::{Key, KeyEvent, PointerPress, TextEdit, Tx, Waker};
use rune_knobs::Knobs;
use serde_json::{Value, json};
use session_view::{TimelineHost, ViewState};
use uuid::Uuid;

use crate::chat_source::ChatSource;
use crate::gateway::{Connection, Event, text};
use crate::model_options::Model;
use crate::{sidebar_state, transcript};

const LIVE_HISTORY_INTERVAL: Duration = Duration::from_secs(2);
const RECENT_TRANSCRIPTS: usize = 4;

#[derive(Default)]
pub struct HistoryItem {
    pub id: String,
    pub title: String,
    pub source: ChatSource,
    pub pinned: bool,
    pub unread: bool,
    pub running: bool,
    activity: f64,
    listed_activity: f64,
    live: bool,
    stored: bool,
    revision: u64,
}

pub struct HistoryMenu {
    pub id: String,
    pub pointer: Option<PointerPress>,
}

#[derive(Clone, Copy, PartialEq)]
pub enum SidebarFlag {
    Pinned,
    Unread,
}

impl SidebarFlag {
    fn key(self) -> &'static str {
        match self {
            Self::Pinned => "pinned",
            Self::Unread => "unread",
        }
    }
}

#[derive(Default)]
pub enum Link {
    #[default]
    Connecting,
    Connected,
    Offline(String),
    Preview,
}

#[derive(Default)]
pub enum Conversation {
    #[default]
    Draft,
    Opening(String),
    Chat(Box<Chat>),
}

pub enum Turn {
    Idle,
    Starting,
    Running,
    Stopping,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ContextUsage {
    pub used: u64,
    pub limit: u64,
    pub estimated: bool,
}

impl ContextUsage {
    fn parse(usage: &Value) -> Option<Self> {
        let limit = usage["context_max"].as_u64().filter(|n| *n > 0)?;
        Some(Self {
            used: usage["context_used"].as_u64()?.min(limit),
            limit,
            estimated: usage["context_estimated"] == true,
        })
    }

    pub fn percent(self) -> usize {
        (100.0 * self.used as f64 / self.limit as f64).round() as usize
    }
}

pub struct Chat {
    pub usage: Option<ContextUsage>,
    stored_id: String,
    runtime_id: String,
    source: ChatSource,
    subscription: Option<String>,
    epoch: String,
    sequence: u64,
    generation: Option<u64>,
    revision: u64,
    input: bool,
    streamed: bool,
    pub talk: Transcript,
    pub turn: Turn,
}

pub struct PastedImage {
    extension: &'static str,
    pub attachment: Attachment,
}

#[derive(Default)]
struct ComposerDraft {
    edit: TextEdit,
    images: Vec<PastedImage>,
    files: Vec<PathBuf>,
    attachment_reads: Vec<Uuid>,
}

#[derive(Default)]
struct Uploaded {
    images: Vec<Value>,
    references: Vec<String>,
}

impl ComposerDraft {
    fn has_attachments(&self) -> bool {
        !self.images.is_empty() || !self.files.is_empty()
    }

    fn has_content(&self) -> bool {
        !self.edit.text.trim().is_empty() || self.has_attachments()
    }
}

pub struct Permission {
    id: Value,
    request_id: String,
    pub title: String,
    pub detail: String,
    pub options: Vec<(String, String)>,
}

pub struct ModelConfirmation {
    model: Model,
    pub message: String,
    token: String,
}

pub struct SendConfirmation {
    session: String,
    pub source: ChatSource,
}

#[derive(Default)]
pub struct Desktop {
    pub message_nav: crate::ui::MessageNav,
    pub tasks: tasks::Tasks,
    pub history: history::History,
    pub selection: models::ModelSelection,
    pub link: Link,
    pub conversation: Conversation,
    pub opening_talk: Option<Transcript>,
    draft: ComposerDraft,
    attachments: Option<attachments::Worker>,
    pub find: crate::find::Find,
    drafts: drafts::DraftStore,
    focused: bool,
    unseen_reply: Option<String>,
    main_window: Option<rune::WindowHandle>,
    #[cfg(windows)]
    pub app_handle: Option<rune::AppHandle<Desktop>>,
    #[cfg(windows)]
    notification_target: Option<String>,
    pub error: Option<String>,
    pub sidebar: bool,
    #[cfg(windows)]
    pub browser: crate::browser::Browser,
    pub send_confirmation: Option<SendConfirmation>,
    pub permissions: VecDeque<Permission>,
    saved_drafts: HashMap<String, ComposerDraft>,
    save_due: Option<f64>,
    background_chats: HashMap<String, Box<Chat>>,
    recent_transcripts: VecDeque<Transcript>,
    pending: HashMap<u64, (f64, Request)>,
    connecting_since: f64,
    next_id: u64,
    clock: f64,
    wall_time: i64,
    connection: Option<Connection>,
    profile_home: Option<PathBuf>,
    waker: Option<Waker>,
    view: ViewState,
    knobs: Knobs,
}

impl Desktop {
    pub fn new() -> Self {
        let mut desktop = Self::default();
        desktop.focused = true;
        desktop.sidebar = true;
        desktop
    }

    pub fn connect(&mut self) {
        let Some(waker) = self.waker.clone() else {
            return;
        };
        self.link = Link::Connecting;
        self.connecting_since = self.clock;
        self.connection = Some(Connection::start(waker));
    }

    fn disconnect(&mut self, reason: String) {
        for (_, (_, operation)) in std::mem::take(&mut self.pending) {
            match operation {
                Request::Create { draft } | Request::UploadAttachment { draft, .. } => {
                    self.restore_draft(draft)
                }
                // A submit can have reached Hermes before its acknowledgement was lost.
                // Only a gateway refusal proves it is safe to restore for another send.
                _ => {}
            }
        }
        self.link = Link::Offline(reason);
        self.tasks.running_processes(&Value::Null);
        self.connection = None;
        // Retain the profile for offline drafts and detect profile changes on reconnect.
        self.history.disconnect();
        self.selection.disconnect();
        self.permissions.clear();
        self.send_confirmation = None;
        self.background_chats.clear();
        self.recent_transcripts.clear();
        #[cfg(windows)]
        self.browser.disconnect_vault();
        if let Conversation::Chat(chat) = &mut self.conversation {
            chat.subscription = None;
        }
    }

    fn requests(&self) -> impl Iterator<Item = &Request> {
        self.pending.values().map(|(_, op)| op)
    }

    #[cfg(windows)]
    pub fn browser_vault(&mut self) {
        if let Some(request) = self.browser.open_vault() {
            if matches!(self.link, Link::Connected) {
                self.load_browser_vault(request);
            } else {
                self.browser.vault_list(request, None);
            }
        }
    }

    #[cfg(windows)]
    fn load_browser_vault(&mut self, request: u64) {
        self.rpc(Request::VaultList(request), "vault.list", json!({}));
        if matches!(self.link, Link::Connected) {
            self.rpc(Request::VaultSources(request), "vault.sources", json!({}));
        }
    }

    #[cfg(windows)]
    pub fn unlock_browser_vault(&mut self) {
        if let Some((request, params)) = self.browser.take_vault_unlock() {
            self.rpc(Request::VaultUnlock(request), "vault.unlock", params);
        }
    }

    #[cfg(windows)]
    pub fn fill_browser_login(&mut self, handle: &str) {
        if let Some(target) = self.browser.begin_fill(handle) {
            self.rpc(
                Request::VaultFill(target.clone()),
                "vault.preview.fill",
                json!({"handle": handle, "target": target}),
            );
        }
    }

    #[cfg(windows)]
    pub(crate) fn sync_browser_session(&mut self) {
        let session = self.runtime_id().map(str::to_owned);
        self.browser.set_session(session.as_deref());
    }

    #[cfg(windows)]
    pub fn browse_local_file(&mut self, tx: &mut Tx) {
        self.browser.options = false;
        tx.open_file(
            rune::FileDialogOptions {
                title: "Preview a local file".into(),
                ..rune::FileDialogOptions::default()
            },
            |desktop: &mut Desktop, result, _| match result {
                Ok(Some(path)) => {
                    desktop.sync_browser_session();
                    desktop.browser.open_file(path);
                }
                Ok(None) => {}
                Err(_) => desktop.browser.error = Some("Could not open the file picker."),
            },
        );
    }

    #[cfg(windows)]
    pub fn insert_browser_notes(&mut self, tx: &mut Tx) {
        self.sync_browser_session();
        if let Some((notes, images)) = self.browser.take_notes() {
            let mut draft = self.draft.edit.text.trim_end().to_owned();
            if !draft.is_empty() {
                draft.push_str("\n\n");
            }
            draft.push_str(&notes);
            self.draft.edit = TextEdit::new(draft);
            self.save_due = Some(self.clock);
            for (index, bytes) in images.into_iter().enumerate() {
                self.queue_attachment(attachments::Input::Image(
                    bytes.into(),
                    "png",
                    Some(format!("Page annotation {}.png", index + 1)),
                ));
            }
            if tx.window_key() == Some("browser") {
                tx.focus_window("main");
            } else {
                tx.focus("composer-input", false);
            }
        }
    }

    pub fn window_focus(&mut self, focused: bool, _: &mut Tx) {
        self.focused = focused;
        if focused
            && let Some(id) = self.unseen_reply.take()
            && self.active_session_id() == Some(&id)
        {
            self.write_sidebar_flag(&id, SidebarFlag::Unread, false, true);
        }
    }

    pub fn bind_window(&mut self, window: rune::WindowHandle) {
        self.main_window = Some(window);
        self.update_badge();
    }

    fn update_badge(&self) {
        if let Some(window) = &self.main_window {
            let count = self.history.unread_count;
            window.set_taskbar(
                rune::Taskbar::new().badge(count as u32, format!("{count} unread chats")),
            );
        }
    }

    #[cfg(windows)]
    fn notify_completion(&self, id: &str, data: &Value) {
        let title = self
            .history
            .items
            .iter()
            .find(|entry| entry.id == id)
            .map_or("Hermes Rune", |entry| entry.title.as_str());
        let failed = data["error"]
            .as_str()
            .is_some_and(|error| !error.is_empty());
        let Some(handle) = self.app_handle.clone() else {
            return;
        };
        let id = id.to_owned();
        let profile = self.profile_home.clone();
        let activate = move || {
            let id = id.clone();
            let profile = profile.clone();
            handle.update(move |app, _| {
                if app.profile_home != profile {
                    return;
                }
                if let Some(window) = &app.main_window {
                    window.focus();
                }
                app.notification_target = Some(id);
                if matches!(app.link, Link::Offline(_)) {
                    app.connect();
                }
            });
        };
        if let Err(error) = crate::notifications::completed(title, failed, activate) {
            eprintln!("Windows notification: {error}");
        }
    }

    // Delay navigation until an in-flight send has finished using the current draft.
    #[cfg(windows)]
    fn follow_notification(&mut self) -> bool {
        if !matches!(self.link, Link::Connected) || self.switching_blocked() {
            return false;
        }
        let Some(id) = self.notification_target.take() else {
            return false;
        };
        let id = self.history.aliases.get(&id).cloned().unwrap_or(id);
        if self.browser.open && !self.browser.detached() {
            self.browser.hide();
        }
        self.select(&id);
        true
    }

    fn prune_user_messages(&self) {
        let active = match &self.conversation {
            Conversation::Chat(chat) => Some(chat),
            _ => None,
        };
        let ids: HashSet<_> = active
            .into_iter()
            .chain(self.background_chats.values())
            .map(|chat| &chat.talk)
            .chain(self.recent_transcripts.iter())
            .chain(self.opening_talk.iter())
            .chain(self.tasks.reader.iter().map(|r| &r.talk))
            .flat_map(|talk| talk.messages.iter())
            .filter_map(|message| match message {
                Message::User { id, .. } => Some(id.as_str()),
                _ => None,
            })
            .collect();
        retain_user_messages(&|id| ids.contains(id));
    }

    pub fn locked(&self) -> bool {
        matches!(self.conversation, Conversation::Opening(_))
            || self.switching_blocked()
            || self.requests().any(|operation| {
                matches!(operation, Request::Snapshot { requested, .. }
                    if self.active_session_id() == Some(requested))
            })
    }

    fn switching_blocked(&self) -> bool {
        self.requests().any(|operation| {
            matches!(
                operation,
                Request::Create { .. }
                    | Request::Prompt { .. }
                    | Request::UploadAttachment { .. }
                    | Request::SwitchModel { .. }
                    | Request::SetEffort { .. }
                    | Request::SetSpeed { .. }
            )
        })
    }

    pub fn title(&self) -> &str {
        self.active_session_id()
            .and_then(|id| self.history.items.iter().find(|entry| entry.id == id))
            .map_or("New chat", |entry| &entry.title)
    }

    pub fn chat_source(&self) -> Option<&ChatSource> {
        match &self.conversation {
            Conversation::Chat(chat) => Some(&chat.source),
            Conversation::Opening(id) => self
                .history
                .items
                .iter()
                .find(|item| &item.id == id)
                .map(|item| &item.source),
            Conversation::Draft => None,
        }
    }

    fn leave(&mut self) {
        self.message_nav = Default::default();
        self.tasks = Default::default();
        self.find = Default::default();
        self.view.media.viewing = None;
        self.opening_talk = None;
        self.pending.retain(|_, (_, operation)| {
            !matches!(
                operation,
                Request::TranscriptPreview(_)
                    | Request::Task(..)
                    | Request::ContextBreakdown(_)
                    | Request::Models { .. }
                    | Request::Interrupt { .. }
            )
        });
        if let Conversation::Chat(chat) =
            std::mem::replace(&mut self.conversation, Conversation::Draft)
        {
            if !matches!(chat.turn, Turn::Idle) && chat.subscription.is_some() {
                self.background_chats.insert(chat.stored_id.clone(), chat);
            } else {
                self.detach(&chat);
                self.recent_transcripts
                    .retain(|talk| talk.session != chat.stored_id);
                self.recent_transcripts.push_front(chat.talk);
                self.recent_transcripts.truncate(RECENT_TRANSCRIPTS);
            }
        }
        self.prune_user_messages();
        self.history.menu = None;
        self.selection.leave_chat();
        self.permissions.clear();
        self.send_confirmation = None;
        self.error = None;
    }

    fn detach(&mut self, chat: &Chat) {
        if let Some(subscription) = &chat.subscription
            && matches!(self.link, Link::Connected)
        {
            let params = json!({"session_id": chat.runtime_id, "subscription_id": subscription});
            self.rpc(Request::Detach, "session.detach", params);
        }
    }

    pub fn new_chat(&mut self, tx: &mut Tx) {
        if self.switching_blocked() {
            return;
        }
        self.switch_draft("");
        self.leave();
        self.conversation = Conversation::Draft;
        tx.focus("composer-input", false);
    }

    pub fn select(&mut self, id: &str) {
        if self.switching_blocked() || !matches!(self.link, Link::Connecting | Link::Connected) {
            return;
        }
        if self.active_session_id() == Some(id) {
            self.mark_open_chat_read(id);
            return;
        }
        self.switch_draft(id);
        self.leave();
        self.conversation = self
            .background_chats
            .remove(id)
            .map_or_else(|| Conversation::Opening(id.into()), Conversation::Chat);
        if matches!(self.conversation, Conversation::Opening(_)) {
            self.opening_talk = self
                .recent_transcripts
                .iter()
                .position(|talk| talk.session == id)
                .and_then(|index| self.recent_transcripts.remove(index));
            if self.opening_talk.is_none() {
                if let Some(preview) = self
                    .history
                    .db
                    .as_ref()
                    .and_then(|db| sidebar_state::preview(db, id))
                {
                    self.opening_talk = Some(transcript::from_snapshot(id, &preview, None));
                } else if matches!(self.link, Link::Connected) {
                    self.read_transcript_preview(id);
                }
            }
        }
        if matches!(self.link, Link::Connected) {
            self.snapshot(true);
            self.mark_open_chat_read(id);
        }
    }

    fn read_transcript_preview(&mut self, id: &str) {
        self.rpc(
            Request::TranscriptPreview(id.into()),
            "session.transcript",
            json!({"session_id": id, "order": "latest", "limit": 20}),
        );
    }

    pub fn approve(&mut self, option: Option<String>) {
        if let Some(permission) = self.permissions.pop_front() {
            let choice = option
                .filter(|id| {
                    permission
                        .options
                        .iter()
                        .any(|(available, _)| available == id)
                })
                .unwrap_or_else(|| "deny".into());
            self.wire(json!({"jsonrpc": "2.0", "id": permission.id, "result": {"choice": choice}}));
        }
    }

    fn server_request(&mut self, request: &Value) {
        let params = &request["params"];
        if self.runtime_id() != params["session_id"].as_str() {
            return;
        }
        if request["method"] != "approval" {
            self.error = Some(
                "Hermes is waiting for input. Open this chat in Hermes Desktop to answer.".into(),
            );
            return;
        }
        let id = request["id"].clone();
        if self.permissions.iter().any(|pending| pending.id == id) {
            return;
        }
        let detail = ["command", "path", "host", "risk"]
            .into_iter()
            .map(|key| text(params, key))
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join("\n");
        let mut options = Vec::new();
        for (value, label) in [
            ("once", "Allow once"),
            ("session", "Allow for this chat"),
            ("always", "Always allow"),
            ("deny", "Deny"),
        ] {
            if value == "deny"
                || params["choices"]
                    .as_array()
                    .is_some_and(|choices| choices.iter().any(|choice| choice == value))
            {
                options.push((value.into(), label.into()));
            }
        }
        self.permissions.push_back(Permission {
            id,
            request_id: text(params, "request_id").into(),
            title: params["description"]
                .as_str()
                .filter(|description| !description.is_empty())
                .unwrap_or("Tool approval")
                .into(),
            detail,
            options,
        });
    }

    fn runtime_id(&self) -> Option<&str> {
        match &self.conversation {
            Conversation::Chat(chat) => Some(&chat.runtime_id),
            _ => None,
        }
    }

    fn connected(&mut self) {
        self.link = Link::Connected;
        let opening = match &self.conversation {
            Conversation::Opening(id) => Some(id.clone()),
            _ => None,
        };
        if let Some(id) = &opening
            && self.opening_talk.is_none()
        {
            self.read_transcript_preview(id);
        }
        self.snapshot(true);
        if let Some(id) = opening {
            self.mark_open_chat_read(&id);
        }
        self.history(false);
        self.live_history();
    }
}

impl TimelineHost for Desktop {
    fn reply_blocks(
        &self,
        key: &str,
        src: &str,
        render: &dyn Fn(std::ops::Range<usize>) -> rune::El,
    ) -> Option<rune::El> {
        crate::ui::deliveries(key, src, render)
    }
    fn user_status_version(&self, id: &str) -> u64 {
        opencode_kit::model::user_created(id).unwrap_or_default() as u64
    }

    fn open_link(&mut self, url: &str, tx: &mut Tx) {
        #[cfg(windows)]
        if tx.button() == rune::PointerButton::Middle {
            self.sync_browser_session();
            if !self.browser.open_link(url, false) {
                self.error = Some("This link cannot open in Rune’s browser.".into());
            }
            return;
        }
        if tx
            .open_url_redacted_then(url, |desktop: &mut Desktop, result, _| {
                if result.is_err() {
                    desktop.error = Some("Could not open the link in your browser.".into());
                }
            })
            .is_err()
        {
            self.error = Some("This link does not have a supported web or email address.".into());
        }
    }

    fn content_width(&self) -> f32 {
        crate::ui::CHAT_COLUMN_WIDTH
    }

    fn knobs(&self) -> &Knobs {
        &self.knobs
    }
    fn clock(&self) -> f64 {
        self.clock
    }
    fn now_ms(&self) -> i64 {
        self.wall_time
    }
    fn active_session_id(&self) -> Option<&str> {
        match &self.conversation {
            Conversation::Draft => None,
            Conversation::Opening(id) => Some(id),
            Conversation::Chat(chat) => Some(&chat.stored_id),
        }
    }
    fn transcript(&self, session: &str) -> Option<&Transcript> {
        if let Some(reader) = &self.tasks.reader
            && reader.talk.session == session
        {
            return Some(&reader.talk);
        }
        match &self.conversation {
            Conversation::Chat(chat) if chat.talk.session == session => Some(&chat.talk),
            _ => self
                .opening_talk
                .as_ref()
                .filter(|talk| talk.session == session),
        }
    }
    fn timeline_busy(&self, transcript: &Transcript) -> bool {
        self.is_session_live(&transcript.session)
    }
    fn is_session_live(&self, id: &str) -> bool {
        if let Some(reader) = &self.tasks.reader
            && reader.talk.session == id
        {
            return self
                .tasks
                .agents
                .iter()
                .any(|a| a.id == reader.child && a.live);
        }
        matches!(&self.conversation, Conversation::Chat(chat) if chat.talk.session == id && !matches!(chat.turn, Turn::Idle))
    }
    fn find_row_version(&self, key: &str) -> u64 {
        self.find.version(key)
    }
    fn find_row_hits(&self, key: &str) -> Option<(&[Vec<std::ops::Range<usize>>], Option<usize>)> {
        self.find.hits(key)
    }
    fn find_text_highlights(
        &self,
        palette: &session_view::palette::Pal,
        key: &str,
    ) -> Vec<rune::TextHighlight> {
        let Some((hits, active)) = self.find.hits(key) else {
            return Vec::new();
        };
        hits.iter()
            .enumerate()
            .filter_map(|(i, hit)| {
                Some(session_view::style::text_mark(
                    palette,
                    hit.first()?.clone(),
                    i,
                    active == Some(i),
                ))
            })
            .collect()
    }
    fn find_markdown_highlights(
        &self,
        palette: &session_view::palette::Pal,
        key: &str,
    ) -> Vec<(&[std::ops::Range<usize>], rune_kit::Highlight)> {
        let Some((hits, active)) = self.find.hits(key) else {
            return Vec::new();
        };
        hits.iter()
            .enumerate()
            .map(|(i, hit)| {
                (
                    hit.as_slice(),
                    session_view::style::markdown_mark(palette, i, active == Some(i)),
                )
            })
            .collect()
    }
    session_view::delegate_view_state!(view);
}

impl Drop for Desktop {
    fn drop(&mut self) {
        self.save_draft();
    }
}

pub fn setup(desktop: &mut Desktop, waker: Waker) {
    let preview = std::env::args().any(|argument| argument == "--preview-ui");
    desktop.view.setup(waker.clone(), preview);
    desktop.attachments = Some(attachments::Worker::start(waker.clone()));
    desktop.waker = Some(waker);
    if preview {
        desktop.link = Link::Preview;
    } else {
        desktop.connect();
        desktop.set_profile(sidebar_state::startup_profile());
        desktop.history.db = sidebar_state::open(desktop.profile_home.as_deref());
        desktop.history(false);
    }
}

pub fn poll(desktop: &mut Desktop, now: f64, tx: &mut Tx) -> bool {
    desktop.clock = now;
    desktop.wall_time = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64;
    let mut changed = desktop.poll_attachments();
    #[cfg(windows)]
    desktop.sync_browser_session();
    #[cfg(windows)]
    if let Some(waker) = &desktop.waker {
        changed |= desktop.browser.poll(waker, tx);
        for answer in std::mem::take(&mut desktop.browser.answers) {
            desktop.wire(answer);
        }
    }
    if let Some(due) = desktop.save_due {
        if now >= due {
            desktop.save_draft();
            changed = true;
        } else {
            tx.wake_after(Duration::from_secs_f64(due - now));
        }
    }
    if desktop.drafts.retry_at.is_some_and(|due| now >= due) {
        desktop.retry_drafts();
        changed = true;
    }
    if let Some(due) = desktop.drafts.retry_at {
        tx.wake_after(Duration::from_secs_f64((due - now).max(0.0)));
    }
    if let Some((due, append)) = desktop.history.retry {
        if now >= due {
            desktop.history(append);
            changed = true;
        }
        if let Some((due, _)) = desktop.history.retry {
            tx.wake_after(Duration::from_secs_f64((due - now).max(0.0)));
        }
    }
    if let Some(due) = desktop.history.search_due {
        if now >= due {
            desktop.history.search_due = None;
            if desktop.history.query != desktop.history.search.text.trim() {
                desktop.refresh_history();
                changed = true;
            }
        } else {
            tx.wake_after(Duration::from_secs_f64(due - now));
        }
    }
    for _ in 0..256 {
        let Some(event) = desktop
            .connection
            .as_ref()
            .and_then(|connection| connection.events.try_recv().ok())
        else {
            break;
        };
        changed = true;
        match event {
            Event::Message(message) => desktop.handle(message, tx),
            Event::Closed(error) => desktop.disconnect(error),
        }
    }
    #[cfg(windows)]
    {
        changed |= desktop.follow_notification();
    }
    if matches!(desktop.link, Link::Connected) {
        desktop.poll_tasks(tx);
        if now >= desktop.history.live_due {
            desktop.live_history();
        }
        tx.wake_after(Duration::from_secs_f64(
            (desktop.history.live_due - now).max(0.0),
        ));
    }
    changed |= desktop.check_deadlines(tx);
    if changed && let Some(wake) = &desktop.waker {
        wake();
    }
    changed | desktop.track_message(tx) | session_view::poll(desktop, now, tx)
}

pub fn on_key(desktop: &mut Desktop, event: &KeyEvent, tx: &mut Tx) -> bool {
    if event.is_command('f') && matches!(desktop.conversation, Conversation::Chat(_)) {
        desktop.open_find(tx);
    } else if event.key == Key::Escape && desktop.find.open {
        desktop.close_find(tx);
    } else if event.is_command('n') {
        desktop.new_chat(tx);
    } else if event.is_command('k') {
        desktop.sidebar = true;
        tx.focus("history-search", false);
    } else if event.key == Key::Escape && desktop.send_confirmation.is_some() {
        desktop.cancel_send(tx);
    } else if event.key == Key::Escape && desktop.diagrams().is_open() {
        session_view::diagram::close(desktop, tx);
    } else if event.key == Key::Escape
        && (desktop.selection.picker || desktop.selection.effort_picker)
    {
        desktop.selection.picker = false;
        desktop.selection.effort_picker = false;
    } else if event.key == Key::Escape && desktop.tasks.open {
        if desktop.tasks.reader.take().is_none() {
            desktop.tasks.open = false;
        }
    } else {
        return event.key == Key::Escape && desktop.stop();
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(windows)]
    use crate::gateway::Outgoing;

    #[test]
    fn new_chat_and_existing_chat_keep_separate_drafts() {
        let profile = std::env::temp_dir().join(Uuid::new_v4().to_string());
        std::fs::create_dir(&profile).unwrap();
        {
            let mut app = Desktop::new();
            app.set_profile(Some(profile.clone()));
            app.draft.edit = TextEdit::new("Unsent\nmessage");
            app.save_due = Some(1.0);
            app.draft.files.push("README.md".into());
            app.switch_draft("chat");
            app.conversation = Conversation::Opening("chat".into());
            assert!(!app.draft.has_content());
            assert!(app.has_draft(""));
            assert!(!app.has_draft("chat"));
            app.draft.edit = TextEdit::new("Other draft");
            app.save_due = Some(2.0);
            app.switch_draft("");
            app.conversation = Conversation::Draft;
            assert_eq!(app.draft_text().text, "Unsent\nmessage");
            assert_eq!(app.draft_files(), &[PathBuf::from("README.md")]);
        }
        {
            let mut app = Desktop::new();
            app.set_profile(Some(profile.clone()));
            assert_eq!(app.draft_text().text, "Unsent\nmessage");
            assert!(app.draft_files().is_empty());
            assert_eq!(app.load_text("chat").text, "Other draft");
            assert!(app.has_draft("chat"));
            app.draft = ComposerDraft::default();
            app.save_due = Some(3.0);
            app.save_draft();
            assert!(app.load_text("").text.is_empty());
            assert!(!app.has_draft(""));
        }
        std::fs::remove_file(profile.join("rune-drafts.db")).unwrap();
        std::fs::remove_dir(profile).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn notification_waits_for_send_and_resumes_the_target_once() {
        let (connection, commands) = Connection::for_test();
        let mut app = Desktop::new();
        app.connection = Some(connection);
        app.link = Link::Connected;
        app.notification_target = Some("finished".into());
        app.pending.insert(
            1,
            (
                60.0,
                Request::Create {
                    draft: ComposerDraft::default(),
                },
            ),
        );
        assert!(!app.follow_notification());
        app.pending.clear();
        app.draft.edit = TextEdit::new("Keep this draft");
        assert!(app.follow_notification());
        assert!(!app.follow_notification());
        assert!(app.has_draft(""));
        assert_eq!(app.active_session_id(), Some("finished"));
        let requests: Vec<_> = commands.try_iter().map(Outgoing::encode).collect();
        let resume = requests
            .iter()
            .find(|r| r["method"] == "session.resume")
            .unwrap();
        assert_eq!(resume["params"]["session_id"], "finished");
    }

    #[cfg(windows)]
    #[test]
    fn saved_thread_fetches_context_by_runtime_id_when_resume_omits_usage() {
        let (connection, commands) = Connection::for_test();
        let mut app = Desktop::new();
        app.connection = Some(connection);
        app.link = Link::Connected;
        let mut tx = Tx::default();
        let snapshot = json!({"session_id": "runtime", "stored_session_id": "stored", "info": {}});
        app.open_snapshot(&snapshot, "stored", true, &mut tx);
        let request = commands.try_recv().unwrap().encode();
        assert_eq!(request["method"], "session.context_breakdown");
        assert_eq!(request["params"]["session_id"], "runtime");
        app.handle(
            json!({"id": request["id"], "result": {
                "context_used": 45190, "context_max": 272000, "estimated_total": 49928
            }}),
            &mut tx,
        );
        let Conversation::Chat(chat) = &app.conversation else {
            panic!()
        };
        assert_eq!(chat.usage.unwrap().percent(), 17);
        app.open_snapshot(&snapshot, "stored", false, &mut tx);
        let stale = commands.try_recv().unwrap().encode();
        app.open_snapshot(
            &json!({"session_id":"other", "info":{"usage":{
                "context_used": 10, "context_max":100
            }}}),
            "other",
            true,
            &mut tx,
        );
        assert!(commands.try_recv().is_err());
        app.handle(
            json!({"id": stale["id"], "result":{"context_used": 99,"context_max":100}}),
            &mut tx,
        );
        let Conversation::Chat(chat) = &app.conversation else {
            panic!()
        };
        assert_eq!(chat.usage.unwrap().percent(), 10);
    }

    #[test]
    fn context_tracks_occupancy_and_ignores_lifetime_totals() {
        assert!(ContextUsage::parse(&json!({"total":999, "context_max":1000})).is_none());
        assert!(ContextUsage::parse(&json!({"context_used":100, "context_max":0})).is_none());
        let usage = ContextUsage::parse(
            &json!({"context_used": 351, "context_max":1000, "context_estimated":true}),
        )
        .unwrap();
        assert_eq!(usage.percent(), 35);
        assert!(usage.estimated);
    }
}
