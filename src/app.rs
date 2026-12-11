use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::{Engine, engine::general_purpose::STANDARD};
use opencode_kit::model::{Attachment, Message, Transcript, retain_user_messages};
use rune::{ClipboardContent, Key, KeyEvent, PointerPress, TextEdit, Tx, Waker};
use rune_knobs::Knobs;
use serde_json::{Value, json};
use session_view::composer::attachments::{clipboard_image_format, is_rich_text_paste};
use session_view::{TimelineHost, ViewState};
use uuid::Uuid;

use crate::chat_source::ChatSource;
use crate::gateway::{Connection, Event, request, text};
use crate::model_options::{Capabilities, Catalog, Model, ReasoningOptions, Speed, Variant};
use crate::{sidebar_state, transcript};

const LIVE_HISTORY_INTERVAL: Duration = Duration::from_secs(2);
const RECENT_TRANSCRIPTS: usize = 4;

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

pub enum Link {
    Connecting,
    Connected,
    Offline(String),
    Preview,
}

pub enum Conversation {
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
    image_reads: Vec<Uuid>,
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

    fn attach(&mut self, path: &Path) -> Result<(), String> {
        if !path.is_file() {
            return Err(format!("Cannot attach {}", path.display()));
        }
        let extension = path
            .extension()
            .and_then(|ext| ext.to_str())
            .unwrap_or_default();
        if let Some(mime) = transcript::image_mime(extension) {
            let extension = mime.strip_prefix("image/").unwrap();
            if path.metadata().map_err(|e| e.to_string())?.len() > 25 * 1024 * 1024 {
                return Err("Images must be 25 MB or smaller.".into());
            }
            let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
            Desktop::add_image(self, bytes.into(), extension)?;
            if let Some(image) = self.images.last_mut() {
                image.attachment.name = path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned();
            }
        } else if !self.files.iter().any(|file| file == path) {
            self.files.push(path.to_owned());
        }
        Ok(())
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
    pub message: String,
    model: Model,
    token: String,
}

pub struct SendConfirmation {
    session: String,
    pub source: ChatSource,
}

enum Request {
    Hello,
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
        session: String,
        speed: Speed,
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

pub struct Desktop {
    pub link: Link,
    pub conversation: Conversation,
    pub opening_talk: Option<Transcript>,
    draft: ComposerDraft,
    pub search: TextEdit,
    pub find: crate::find::Find,
    pub history: Vec<HistoryItem>,
    pub unread_count: usize,
    pub unread_only: bool,
    draft_ids: HashSet<String>,
    focused: bool,
    unseen_reply: Option<String>,
    main_window: Option<rune::WindowHandle>,
    #[cfg(windows)]
    pub app_handle: Option<rune::AppHandle<Desktop>>,
    #[cfg(windows)]
    notification_target: Option<String>,
    pub history_cursor: Option<String>,
    pub history_loading: bool,
    local_history: bool,
    history_aliases: HashMap<String, String>,
    pub error: Option<String>,
    pub sidebar: bool,
    #[cfg(windows)]
    pub browser: crate::browser::Browser,
    pub history_menu: Option<HistoryMenu>,
    pub model_picker: bool,
    pub model_search: TextEdit,
    model: Option<String>,
    model_provider: Option<String>,
    draft_model: Option<Model>,
    catalog: Option<Catalog>,
    pub model_confirmation: Option<ModelConfirmation>,
    pub send_confirmation: Option<SendConfirmation>,
    pub effort_picker: bool,
    effort: String,
    pub effort_wire: String,
    draft_effort: Option<&'static str>,
    profile_effort: Option<String>,
    pub next_effort: Option<&'static str>,
    speed: Speed,
    draft_speed: Option<Speed>,
    profile_speed: Option<Speed>,
    pub permissions: VecDeque<Permission>,
    saved_drafts: HashMap<String, ComposerDraft>,
    draft_db: Option<rusqlite::Connection>,
    save_due: Option<f64>,
    background_chats: HashMap<String, Box<Chat>>,
    recent_transcripts: VecDeque<Transcript>,
    pin_lookup_results: HashMap<String, Option<String>>,
    pending: HashMap<u64, Request>,
    next_id: u64,
    history_dirty: bool,
    history_query: String,
    search_due: Option<f64>,
    live_history_due: f64,
    clock: f64,
    wall_time: i64,
    connection: Option<Connection>,
    profile_home: Option<PathBuf>,
    sidebar_db: Option<rusqlite::Connection>,
    waker: Option<Waker>,
    view: ViewState,
    knobs: Knobs,
}

impl Desktop {
    pub fn new() -> Self {
        Self {
            link: Link::Connecting,
            conversation: Conversation::Draft,
            opening_talk: None,
            draft: ComposerDraft::default(),
            search: TextEdit::new(""),
            find: Default::default(),
            history: Vec::new(),
            unread_count: 0,
            unread_only: false,
            draft_ids: HashSet::new(),
            focused: true,
            unseen_reply: None,
            main_window: None,
            #[cfg(windows)]
            app_handle: None,
            #[cfg(windows)]
            notification_target: None,
            history_cursor: None,
            history_loading: false,
            local_history: false,
            history_aliases: HashMap::new(),
            error: None,
            sidebar: true,
            #[cfg(windows)]
            browser: crate::browser::Browser::new(),
            history_menu: None,
            model_picker: false,
            model_search: TextEdit::default(),
            model: None,
            model_provider: None,
            draft_model: None,
            catalog: None,
            model_confirmation: None,
            send_confirmation: None,
            effort_picker: false,
            effort: String::new(),
            effort_wire: String::new(),
            draft_effort: None,
            profile_effort: None,
            next_effort: None,
            speed: Speed::Normal,
            draft_speed: None,
            profile_speed: None,
            permissions: VecDeque::new(),
            saved_drafts: HashMap::new(),
            draft_db: None,
            save_due: None,
            background_chats: HashMap::new(),
            recent_transcripts: VecDeque::new(),
            pin_lookup_results: HashMap::new(),
            pending: HashMap::new(),
            next_id: 0,
            history_dirty: false,
            history_query: String::new(),
            search_due: None,
            live_history_due: 0.0,
            clock: 0.0,
            wall_time: 0,
            connection: None,
            profile_home: None,
            sidebar_db: None,
            waker: None,
            view: ViewState::default(),
            knobs: Knobs::default(),
        }
    }

    pub fn connect(&mut self) {
        let Some(waker) = self.waker.clone() else {
            return;
        };
        self.link = Link::Connecting;
        self.connection = Some(Connection::start(waker));
    }

    fn disconnect(&mut self, reason: String) {
        for (_, operation) in std::mem::take(&mut self.pending) {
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
        self.connection = None;
        // Retain the profile for offline drafts and detect profile changes on reconnect.
        self.sidebar_db = None;
        self.local_history = false;
        self.history_aliases.clear();
        self.catalog = None;
        self.profile_effort = None;
        self.profile_speed = None;
        self.model_picker = false;
        self.effort_picker = false;
        self.history_loading = false;
        self.permissions.clear();
        self.model_confirmation = None;
        self.send_confirmation = None;
        self.background_chats.clear();
        self.recent_transcripts.clear();
        self.pin_lookup_results.clear();
        self.history_menu = None;
        #[cfg(windows)]
        self.browser.disconnect_vault();
        if let Conversation::Chat(chat) = &mut self.conversation {
            chat.subscription = None;
        }
    }

    fn wire(&mut self, message: Value) {
        if !self
            .connection
            .as_ref()
            .is_some_and(|connection| connection.send(message))
        {
            self.disconnect("The Hermes gateway disconnected. Reconnect to check the chat.".into());
        }
    }

    fn rpc(&mut self, operation: Request, method: &str, params: Value) {
        self.next_id += 1;
        let id = self.next_id;
        self.pending.insert(id, operation);
        self.wire(request(id, method, params));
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
    fn sync_browser_session(&mut self) {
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
            for bytes in images {
                let number = self.draft.images.len() + 1;
                match Self::add_image(&mut self.draft, bytes.into(), "png") {
                    Ok(()) => {
                        if let Some(image) = self.draft.images.last_mut() {
                            image.attachment.name = format!("Page annotation {number}.png");
                        }
                    }
                    Err(error) => self.error = Some(error.into()),
                }
            }
            if tx.window_key() == Some("browser") {
                tx.focus_window("main");
            } else {
                tx.focus("composer-input", false);
            }
        }
    }

    pub fn toggle_unread(&mut self, tx: &mut Tx) {
        self.sidebar = true;
        self.unread_only = !self.unread_only;
        self.history_menu = None;
        tx.scroll_to_y("history-scroll", 0.0);
        self.refresh_history();
    }

    pub fn history(&mut self, append: bool) {
        if self.history_loading {
            return;
        }
        let query = self.search.text.trim().to_owned();
        let append = append && self.history_query == query;
        let offset = if append {
            self.history_cursor
                .as_deref()
                .and_then(|cursor| cursor.strip_prefix("local:"))
                .and_then(|offset| offset.parse().ok())
        } else {
            Some(0)
        };
        if let Some(offset) = offset {
            if let Some(page) = self
                .sidebar_db
                .as_ref()
                .and_then(|db| sidebar_state::history_page(db, &query, offset, self.unread_only))
            {
                self.local_history = true;
                self.history_query = query;
                self.receive_history(&page, append);
                return;
            }
            if self.local_history {
                return;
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
            let Some(cursor) = &self.history_cursor else {
                return;
            };
            params["cursor"] = json!(cursor);
        }
        self.history_loading = true;
        self.history_query.clone_from(&query);
        self.rpc(Request::History { append, query }, "session.list", params);
        if !append {
            self.live_history();
        }
    }

    fn live_history(&mut self) {
        self.live_history_due = self.clock + LIVE_HISTORY_INTERVAL.as_secs_f64();
        if !self
            .pending
            .values()
            .any(|request| matches!(request, Request::LiveHistory))
        {
            self.rpc(
                Request::LiveHistory,
                "session.list",
                json!({"scope": "live", "limit": 200, "picker": !self.local_history}),
            );
        }
    }

    pub fn set_sidebar_flag(&mut self, id: &str, flag: SidebarFlag, value: bool) {
        self.history_menu = None;
        self.write_sidebar_flag(id, flag, value, true);
    }

    fn write_sidebar_flag(&mut self, id: &str, flag: SidebarFlag, value: bool, retry: bool) {
        if !matches!(self.link, Link::Connected) || self.pending.values().any(|pending| {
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
                    .iter()
                    .find(|item| item.id == id)
                    .map(|item| item.revision)
            })
            .unwrap_or(0);
        self.rpc(
            Request::Sidebar { id: id.into(), flag, value, retry },
            "session.mutate",
            json!({
                "session_id": id, "request_id": Uuid::new_v4().to_string(),
                "expected_revision": revision, "operation": "sidebar", "payload": { (flag.key()): value }
            }),
        );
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
            let count = self.unread_count;
            window.set_taskbar(
                rune::Taskbar::new().badge(count as u32, format!("{count} unread chats")),
            );
        }
    }

    fn update_unread(&mut self) {
        let count = self
            .sidebar_db
            .as_ref()
            .and_then(sidebar_state::unread_count)
            .unwrap_or_else(|| self.history.iter().filter(|item| item.unread).count());
        if self.unread_count != count {
            self.unread_count = count;
            self.update_badge();
        }
    }

    #[cfg(windows)]
    fn notify_completion(&self, id: &str, data: &Value) {
        let title = self
            .history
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
        let id = self.history_aliases.get(&id).cloned().unwrap_or(id);
        if self.browser.open && !self.browser.detached() {
            self.browser.hide();
        }
        self.select(&id);
        true
    }

    fn mark_open_chat_read(&mut self, id: &str) {
        let item = self.history.iter().find(|item| item.id == id);
        let unread = self.sidebar_flags(id).map_or_else(
            || item.is_some_and(|item| item.unread),
            |flags| flags.unread_at(item.map_or(0.0, |item| item.listed_activity)),
        );
        if unread {
            self.write_sidebar_flag(id, SidebarFlag::Unread, false, true);
        }
    }

    fn sidebar_flags(&self, id: &str) -> Option<sidebar_state::Flags> {
        sidebar_state::flags(self.sidebar_db.as_ref()?, id)
    }

    fn mark_background_reply(&mut self, id: &str) {
        // A tracked chat already derives unread from shared activity and its read
        // watermark. Only seed an explicit flag when there is no watermark yet.
        if !self
            .sidebar_flags(id)
            .is_some_and(|flags| flags.watermark.is_some())
        {
            self.write_sidebar_flag(id, SidebarFlag::Unread, true, true);
        }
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
            .flat_map(|talk| talk.messages.iter())
            .filter_map(|message| match message {
                Message::User { id, .. } => Some(id.as_str()),
                _ => None,
            })
            .collect();
        retain_user_messages(&|id| ids.contains(id));
    }

    pub fn search_history(&mut self, tx: &mut Tx) {
        self.search_due = Some(self.clock + 0.22);
        tx.scroll_to_y("history-scroll", 0.0);
        tx.wake_after(Duration::from_millis(220));
    }

    fn refresh_history(&mut self) {
        if self.history_loading {
            self.history_dirty = true;
        } else {
            self.history(false);
        }
    }

    pub fn locked(&self) -> bool {
        matches!(self.conversation, Conversation::Opening(_))
            || self.switching_blocked()
            || self.pending.values().any(|operation| {
                matches!(operation, Request::Snapshot { requested, .. }
                    if self.active_session_id() == Some(requested))
            })
    }

    fn switching_blocked(&self) -> bool {
        self.pending.values().any(|operation| {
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
            .and_then(|id| self.history.iter().find(|entry| entry.id == id))
            .map_or("New chat", |entry| &entry.title)
    }

    pub fn chat_source(&self) -> Option<&ChatSource> {
        match &self.conversation {
            Conversation::Chat(chat) => Some(&chat.source),
            Conversation::Opening(id) => self
                .history
                .iter()
                .find(|item| &item.id == id)
                .map(|item| &item.source),
            Conversation::Draft => None,
        }
    }

    fn set_profile(&mut self, profile: Option<PathBuf>) {
        if self.profile_home == profile {
            return;
        }
        if self.profile_home.is_some() {
            #[cfg(windows)]
            {
                self.notification_target = None;
            }
            self.save_draft();
            self.saved_drafts.clear();
            self.draft = ComposerDraft::default();
            self.save_due = None;
        }
        self.profile_home = profile;
        self.draft_db = self.profile_home.as_ref().and_then(|home| {
            let db = rusqlite::Connection::open(home.join("rune-drafts.db")).ok()?;
            db.busy_timeout(Duration::from_millis(50)).ok()?;
            db.execute_batch(
                "CREATE TABLE IF NOT EXISTS drafts (chat TEXT PRIMARY KEY, body TEXT NOT NULL)",
            )
            .ok()?;
            Some(db)
        });
        self.draft_ids.clear();
        if let Some(db) = &self.draft_db
            && let Ok(mut stmt) = db.prepare("SELECT chat FROM drafts WHERE length(trim(body)) > 0")
            && let Ok(ids) = stmt.query_map([], |row| row.get::<_, String>(0))
        {
            self.draft_ids.extend(ids.flatten());
        }
        if self.save_due.is_none() && self.draft.edit.text.is_empty() {
            self.draft.edit = self.load_text(self.active_session_id().unwrap_or_default());
        }
    }

    pub fn has_draft(&self, id: &str) -> bool {
        if self.active_session_id().unwrap_or_default() == id {
            self.draft.has_content()
        } else if let Some(draft) = self.saved_drafts.get(id) {
            draft.has_content()
        } else {
            self.draft_ids.contains(id)
        }
    }

    fn load_text(&self, id: &str) -> TextEdit {
        let body = self
            .draft_db
            .as_ref()
            .and_then(|db| {
                db.query_row("SELECT body FROM drafts WHERE chat = ?", [id], |row| {
                    row.get::<_, String>(0)
                })
                .ok()
            })
            .unwrap_or_default();
        TextEdit::new(body)
    }

    pub fn draft_changed(&mut self, tx: &mut Tx) {
        self.save_due = Some(self.clock + 0.4);
        tx.wake_after(Duration::from_millis(400));
    }

    fn save_draft(&mut self) {
        if self.save_due.take().is_none() {
            return;
        }
        let Some(db) = &self.draft_db else {
            return;
        };
        let id = self.active_session_id().unwrap_or_default();
        let text = self.draft.edit.text.as_str();
        let result = if text.is_empty() {
            db.execute("DELETE FROM drafts WHERE chat = ?", [id])
        } else {
            db.execute(
                "INSERT OR REPLACE INTO drafts(chat, body) VALUES (?, ?)",
                [id, text],
            )
        };
        if let Err(error) = result {
            eprintln!("Saving draft: {error}");
        } else if text.trim().is_empty() {
            let id = id.to_owned();
            self.draft_ids.remove(&id);
        } else {
            self.draft_ids.insert(id.to_owned());
        }
    }

    fn switch_draft(&mut self, target: &str) {
        let current = self.active_session_id().unwrap_or_default().to_owned();
        if current == target {
            return;
        }
        self.save_draft();
        let next = self
            .saved_drafts
            .remove(target)
            .unwrap_or_else(|| ComposerDraft {
                edit: self.load_text(target),
                ..Default::default()
            });
        let previous = std::mem::replace(&mut self.draft, next);
        if !previous.edit.text.is_empty()
            || previous.has_attachments()
            || !previous.image_reads.is_empty()
        {
            self.saved_drafts.insert(current, previous);
        }
    }

    fn leave(&mut self) {
        self.find = Default::default();
        self.view.media.viewing = None;
        self.opening_talk = None;
        self.pending.retain(|_, operation| {
            !matches!(
                operation,
                Request::TranscriptPreview(_)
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
        self.history_menu = None;
        self.model_picker = false;
        self.effort_picker = false;
        self.model = None;
        self.model_provider = None;
        self.effort.clear();
        self.effort_wire.clear();
        self.next_effort = None;
        self.speed = Speed::Normal;
        self.catalog = None;
        self.permissions.clear();
        self.model_confirmation = None;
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
                    .sidebar_db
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

    fn snapshot(&mut self, opening: bool) {
        let Some(id) = self.active_session_id().map(str::to_owned) else {
            return;
        };
        if self.pending.values().any(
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

    pub fn draft_text(&self) -> &TextEdit {
        &self.draft.edit
    }

    pub fn edit_draft(&mut self) -> &mut TextEdit {
        &mut self.draft.edit
    }

    pub fn draft_images(&self) -> &[PastedImage] {
        &self.draft.images
    }

    pub fn remove_image(&mut self, index: usize) {
        if index < self.draft.images.len() {
            self.draft.images.remove(index);
        }
    }

    pub fn draft_files(&self) -> &[PathBuf] {
        &self.draft.files
    }

    pub fn remove_file(&mut self, index: usize) {
        if index < self.draft.files.len() {
            self.draft.files.remove(index);
        }
    }

    pub fn choose_files(&mut self, tx: &mut Tx) {
        let target = self.active_session_id().map(str::to_owned);
        tx.open_files(
            rune::FileDialogOptions {
                title: "Attach files".into(),
                ..Default::default()
            },
            move |app: &mut Desktop, result, tx| match result {
                Ok(Some(paths)) if app.active_session_id() == target.as_deref() => {
                    app.attach_files(&paths, tx)
                }
                Ok(Some(_)) => app.error = Some("Chat changed. Choose files again.".into()),
                Err(error) => app.error = Some(error.to_string()),
                Ok(None) => {}
            },
        );
    }

    pub fn attach_files(&mut self, paths: &[PathBuf], tx: &mut Tx) {
        self.error = None;
        for path in paths {
            if let Err(error) = self.draft.attach(path) {
                self.error = Some(error);
            }
        }
        tx.focus("composer-input", false);
    }

    pub fn paste_image(&mut self, content: &ClipboardContent, tx: &mut Tx) -> bool {
        if is_rich_text_paste(content) {
            return false;
        }
        if let Some(image) = content.image() {
            self.error = Self::add_image(&mut self.draft, image.png().into(), "png")
                .err()
                .map(str::to_owned);
            return true;
        }
        let Some((format, _, extension)) = clipboard_image_format(content.offered_types()) else {
            return false;
        };
        let read = Uuid::new_v4();
        self.draft.image_reads.push(read);
        tx.read_clipboard_format(format, move |desktop: &mut Desktop, bytes, _| {
            let Some(draft) = std::iter::once(&mut desktop.draft)
                .chain(desktop.saved_drafts.values_mut())
                .find(|draft| draft.image_reads.contains(&read))
            else {
                return;
            };
            draft.image_reads.retain(|id| *id != read);
            desktop.error = bytes
                .ok_or("Could not read the image.")
                .and_then(|bytes| Self::add_image(draft, bytes.into(), extension))
                .err()
                .map(str::to_owned);
        });
        true
    }

    fn add_image(
        draft: &mut ComposerDraft,
        bytes: Arc<[u8]>,
        extension: &'static str,
    ) -> Result<(), &'static str> {
        if bytes.len() > 25 * 1024 * 1024 {
            return Err("Images must be 25 MB or smaller.");
        }
        if draft.images.len() >= 10 {
            return Err("Hermes supports up to 10 images per message.");
        }
        let mime = transcript::image_mime(extension).ok_or("Could not read the image.")?;
        image::load_from_memory(&bytes).map_err(|_| "Could not read the image.")?;
        draft.images.push(PastedImage {
            extension,
            attachment: Attachment {
                name: format!("Pasted image {}.{extension}", draft.images.len() + 1),
                mime: mime.into(),
                bytes,
                media: None,
            },
        });
        Ok(())
    }

    fn restore_draft(&mut self, mut draft: ComposerDraft) {
        if !draft.edit.text.trim().is_empty() && !self.draft.edit.text.trim().is_empty() {
            draft.edit = TextEdit::new(format!("{}\n\n{}", draft.edit.text, self.draft.edit.text));
        } else if draft.edit.text.trim().is_empty() {
            draft.edit = std::mem::take(&mut self.draft.edit);
        }
        draft.images.append(&mut self.draft.images);
        draft.files.append(&mut self.draft.files);
        draft.image_reads.append(&mut self.draft.image_reads);
        self.draft = draft;
        self.save_due = Some(self.clock);
        self.save_draft();
    }

    pub fn can_send(&self) -> bool {
        self.draft.has_content()
            && self.draft.image_reads.is_empty()
            && !self.locked()
            && matches!(self.link, Link::Connected)
            && match &self.conversation {
                Conversation::Chat(chat) => match chat.turn {
                    Turn::Idle => true,
                    Turn::Running => chat.generation.is_some() && !self.draft.has_attachments(),
                    Turn::Starting | Turn::Stopping => false,
                },
                _ => true,
            }
    }

    pub fn send(&mut self, tx: &mut Tx) {
        if !self.can_send() || self.send_confirmation.is_some() {
            return;
        }
        if let Conversation::Chat(chat) = &self.conversation
            && chat.source.confirm_send()
        {
            self.send_confirmation = Some(SendConfirmation {
                session: chat.runtime_id.clone(),
                source: chat.source.clone(),
            });
            return;
        }
        self.submit_draft(tx);
    }

    pub fn confirm_send(&mut self, tx: &mut Tx) {
        let Some(confirmation) = self.send_confirmation.take() else {
            return;
        };
        if self.can_send()
            && matches!(&self.conversation, Conversation::Chat(chat)
                if chat.runtime_id == confirmation.session && chat.source == confirmation.source)
        {
            self.submit_draft(tx);
        }
    }

    pub fn cancel_send(&mut self, tx: &mut Tx) {
        if self.send_confirmation.take().is_some() {
            tx.focus("composer-input", false);
        }
    }

    fn submit_draft(&mut self, tx: &mut Tx) {
        if self.draft.images.len() > 10 {
            self.error = Some("Remove images until there are at most 10.".into());
            return;
        }
        let draft = std::mem::take(&mut self.draft);
        self.save_due = Some(self.clock);
        self.save_draft();
        self.error = None;
        self.model_picker = false;
        self.effort_picker = false;
        tx.focus("composer-input", false);
        match &self.conversation {
            Conversation::Draft => {
                let mut params = json!({
                    "source": "gui", "request_id": Uuid::new_v4().to_string(),
                    "client": {"name": "hermes-rune", "version": env!("CARGO_PKG_VERSION"), "kind": "desktop"}
                });
                if let Some(model) = &self.draft_model {
                    params["model"] = json!(model.id);
                    params["provider"] = json!(model.provider);
                }
                if let Some(effort) = self.draft_effort {
                    params["reasoning"] = json!(effort);
                }
                if let Some(speed) = self.draft_speed {
                    params["service_tier"] = json!(speed.service_tier());
                }
                self.rpc(Request::Create { draft }, "session.create", params);
            }
            Conversation::Chat(chat) => {
                self.submit(chat.runtime_id.clone(), draft, Uploaded::default())
            }
            Conversation::Opening(_) => unreachable!(),
        }
    }

    fn submit(&mut self, session: String, draft: ComposerDraft, uploaded: Uploaded) {
        if !matches!(self.link, Link::Connected) {
            self.restore_draft(draft);
            return;
        }
        if let Conversation::Chat(chat) = &self.conversation
            && !matches!(chat.turn, Turn::Idle)
        {
            if draft.has_attachments() || !matches!(chat.turn, Turn::Running) {
                self.restore_draft(draft);
                return;
            }
            let Some(generation) = chat.generation else {
                self.restore_draft(draft);
                return;
            };
            let params = json!({
                "session_id": session, "text": draft.edit.text.trim(),
                "execution_generation": generation,
            });
            self.rpc(
                Request::Prompt {
                    session,
                    draft,
                    steering_generation: Some(generation),
                },
                "session.steer",
                params,
            );
            return;
        }
        if let Some(image) = draft.images.get(uploaded.images.len()) {
            let params = json!({"session_id": session, "content_base64": STANDARD.encode(&image.attachment.bytes), "ext": image.extension});
            self.rpc(
                Request::UploadAttachment {
                    session,
                    draft,
                    uploaded,
                },
                "image.attach_bytes",
                params,
            );
            return;
        }
        if let Some(path) = draft.files.get(uploaded.references.len()) {
            let params = json!({"session_id": session, "path": path});
            self.rpc(
                Request::UploadAttachment {
                    session,
                    draft,
                    uploaded,
                },
                "file.attach",
                params,
            );
            return;
        }
        // Hermes takes structured image attachments and inline references for other files.
        let mut prompt = draft.edit.text.trim().to_owned();
        for reference in uploaded.references {
            if !prompt.is_empty() {
                prompt.push('\n');
            }
            prompt.push_str(&reference);
        }
        let mut params = json!({"session_id": session, "text": prompt,
            "submission_id": Uuid::new_v4().to_string()});
        if !uploaded.images.is_empty() {
            params["attachments"] = json!(uploaded.images);
        }
        if let Conversation::Chat(chat) = &mut self.conversation {
            chat.turn = Turn::Starting;
        }
        self.rpc(
            Request::Prompt {
                session,
                draft,
                steering_generation: None,
            },
            "prompt.submit",
            params,
        );
    }

    pub fn can_stop(&self) -> bool {
        matches!(self.link, Link::Connected)
            && matches!(&self.conversation, Conversation::Chat(chat) if matches!(chat.turn, Turn::Running) && chat.generation.is_some())
    }

    pub fn stop(&mut self) -> bool {
        if !self.can_stop() {
            return false;
        }
        let Conversation::Chat(chat) = &mut self.conversation else {
            return false;
        };
        let session = chat.runtime_id.clone();
        let generation = chat.generation;
        chat.turn = Turn::Stopping;
        self.rpc(
            Request::Interrupt {
                session: session.clone(),
            },
            "session.interrupt",
            json!({
                "session_id": session, "execution_generation": generation, "hold_queue": true
            }),
        );
        true
    }

    pub fn toggle_models(&mut self, tx: &mut Tx) {
        if self.model_picker {
            self.model_picker = false;
            return;
        }
        if !matches!(self.link, Link::Connected) || self.locked() {
            return;
        }
        self.effort_picker = false;
        self.model_picker = true;
        self.model_search = TextEdit::default();
        tx.scroll_to_y("model-scroll", 0.0);
        tx.focus("model-search", false);
        self.load_model_options();
    }

    fn load_model_options(&mut self) {
        if !self
            .pending
            .values()
            .any(|request| matches!(request, Request::Models { .. }))
        {
            let session = self.runtime_id().map(str::to_owned);
            let mut params = json!({"explicit_only": true});
            if let Some(id) = &session {
                params["session_id"] = json!(id);
            }
            self.rpc(Request::Models { session }, "model.options", params);
        }
        if !self
            .pending
            .values()
            .any(|request| matches!(request, Request::ProfileEffort))
        {
            self.rpc(
                Request::ProfileEffort,
                "config.get",
                json!({"key": "reasoning"}),
            );
        }
        if !self
            .pending
            .values()
            .any(|request| matches!(request, Request::ProfileSpeed))
        {
            self.rpc(Request::ProfileSpeed, "config.get", json!({"key": "fast"}));
        }
    }

    pub fn models(&self) -> &[Model] {
        self.catalog.as_ref().map_or(&[], |catalog| &catalog.models)
    }

    pub fn catalog_loaded(&self) -> bool {
        self.catalog.is_some()
    }

    fn selected_route(&self) -> (&str, &str) {
        if matches!(self.conversation, Conversation::Draft)
            && let Some(model) = &self.draft_model
        {
            return (&model.id, &model.provider);
        }
        if let (Some(model), Some(provider)) = (&self.model, &self.model_provider) {
            return (model, provider);
        }
        let (model, provider) = self.catalog.as_ref().map_or(("", ""), |catalog| {
            (catalog.model.as_str(), catalog.provider.as_str())
        });
        if !model.is_empty() && !provider.is_empty() {
            return (model, provider);
        }
        (
            self.model.as_deref().unwrap_or(model),
            self.model_provider.as_deref().unwrap_or(provider),
        )
    }

    pub fn selected_model_name(&self) -> Option<&str> {
        let (model, _) = self.selected_route();
        (!model.is_empty()).then_some(model)
    }

    pub fn reasoning_options(&self) -> Option<&ReasoningOptions> {
        let (model, provider) = self.selected_route();
        (!model.is_empty()).then_some(())?;
        self.catalog.as_ref()?.reasoning(provider, model)
    }

    pub fn model_capabilities(&self) -> Option<&Capabilities> {
        let (model, provider) = self.selected_route();
        self.catalog.as_ref()?.capabilities(provider, model)
    }

    pub fn model_variant(&self, suffix: &str) -> Option<Variant> {
        let (model, provider) = self.selected_route();
        self.catalog.as_ref()?.variant(provider, model, suffix)
    }

    pub fn current_effort(&self) -> &str {
        if matches!(self.conversation, Conversation::Draft) {
            self.draft_effort.unwrap_or_default()
        } else {
            &self.effort
        }
    }

    pub fn effective_effort(&self) -> &str {
        let current = self.current_effort();
        if current.is_empty() {
            self.profile_effort.as_deref().unwrap_or("medium")
        } else {
            current
        }
    }

    pub fn speed(&self) -> Speed {
        if matches!(self.conversation, Conversation::Draft) {
            self.draft_speed
                .or(self.profile_speed)
                .unwrap_or(Speed::Normal)
        } else {
            self.speed
        }
    }

    pub fn toggle_effort(&mut self) {
        if self.effort_picker {
            self.effort_picker = false;
        } else if matches!(self.link, Link::Connected) && !self.locked() {
            self.model_picker = false;
            self.effort_picker = true;
            self.load_model_options();
        }
    }

    pub fn toggle_thinking(&mut self) {
        let Some(options) = self.reasoning_options() else {
            return;
        };
        if !options.can_disable {
            return;
        }
        if self.effective_effort() != "none" {
            self.choose_effort("none");
        } else if let Some(level) = self
            .profile_effort
            .as_deref()
            .and_then(|default| {
                options
                    .levels()
                    .iter()
                    .copied()
                    .find(|level| *level == default)
            })
            .or_else(|| {
                options
                    .levels()
                    .iter()
                    .copied()
                    .find(|level| *level == "medium")
            })
            .or_else(|| options.levels().first().copied())
        {
            self.choose_effort(level);
        }
    }

    pub fn choose_speed(&mut self, speed: Speed) {
        if self.locked() || !matches!(self.link, Link::Connected) || speed == self.speed() {
            return;
        }
        self.effort_picker = false;
        if let Some(session) = self.runtime_id().map(str::to_owned) {
            let params = json!({"session_id": session, "key": "fast", "value": speed.setting()});
            self.error = None;
            self.rpc(Request::SetSpeed { session, speed }, "config.set", params);
        } else {
            self.draft_speed = Some(speed);
        }
    }

    pub fn choose_effort(&mut self, effort: &'static str) {
        if self.locked()
            || !matches!(self.link, Link::Connected)
            || !self
                .reasoning_options()
                .is_some_and(|options| options.allows(effort))
        {
            return;
        }
        self.effort_picker = false;
        let picked = (!effort.is_empty()).then_some(effort);
        if let Conversation::Chat(chat) = &self.conversation {
            if self.next_effort == Some(effort)
                || (!effort.is_empty() && effort == self.effort && self.next_effort.is_none())
            {
                return;
            }
            let session = chat.runtime_id.clone();
            let params = json!({"session_id": session, "operation": "reasoning", "expected_revision": chat.revision,
                "expected_generation": chat.generation.unwrap_or(0), "request_id": Uuid::new_v4().to_string(),
                "payload": {"effort": picked}});
            self.error = None;
            self.rpc(
                Request::SetEffort { session, effort },
                "session.mutate",
                params,
            );
        } else {
            self.draft_effort = picked;
        }
    }

    pub fn choose_model(&mut self, index: usize) {
        let Some(model) = self.models().get(index).cloned() else {
            return;
        };
        if self.locked() || !matches!(self.link, Link::Connected) {
            return;
        }
        self.effort_picker = false;
        if matches!(self.conversation, Conversation::Draft) {
            if let Some(effort) = self.draft_effort
                && !self
                    .catalog
                    .as_ref()
                    .and_then(|catalog| catalog.reasoning(&model.provider, &model.id))
                    .is_some_and(|options| options.allows(effort))
            {
                self.draft_effort = None;
            }
            self.draft_model = Some(model);
            self.model_picker = false;
        } else if self.is_current_model(&model) {
            self.model_picker = false;
        } else {
            self.switch_model(model, None);
        }
    }

    pub fn is_current_model(&self, model: &Model) -> bool {
        let (active, provider) = self.selected_route();
        active == model.id
            && (provider.is_empty()
                || provider == model.provider
                || self
                    .catalog
                    .as_ref()
                    .is_some_and(|catalog| catalog.provider_matches(&model.provider, provider)))
    }

    pub fn confirm_model(&mut self) {
        if let Some(confirm) = self.model_confirmation.take() {
            self.switch_model(confirm.model, Some(confirm.token));
        }
    }

    fn switch_model(&mut self, model: Model, token: Option<String>) {
        let Conversation::Chat(chat) = &self.conversation else {
            return;
        };
        if self.locked() || !matches!(self.link, Link::Connected) {
            return;
        }
        let session = chat.runtime_id.clone();
        let mut payload = json!({"model": model.id, "provider": model.provider});
        if let Some(token) = token {
            payload["confirm"] = json!(token);
        }
        let params = json!({"session_id": session, "operation": "model", "expected_revision": chat.revision,
            "expected_generation": chat.generation.unwrap_or(0), "request_id": Uuid::new_v4().to_string(), "payload": payload});
        self.model_picker = false;
        self.rpc(
            Request::SwitchModel { session, model },
            "session.mutate",
            params,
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

    fn handle(&mut self, message: Value, tx: &mut Tx) {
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
        let Some(operation) = message["id"]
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
        if self
            .background_chats
            .values()
            .any(|chat| chat.runtime_id == event_session || chat.stored_id == event_session)
            || active_runtime.is_some_and(|id| {
                !event_session.is_empty()
                    && id != event_session
                    && self.active_session_id() != Some(event_session)
            })
        {
            return false;
        }
        let active = self.active_session_id().map(str::to_owned);
        if let Some(Request::Snapshot { events, .. }) =
            self.pending.values_mut().find(|operation| {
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
        for request in self.pending.values_mut() {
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
                    self.history.clear();
                    self.history_cursor = None;
                    self.local_history = false;
                    self.history_aliases.clear();
                }
                self.set_profile(profile);
                self.sidebar_db = sidebar_state::open(self.profile_home.as_deref());
                self.connected();
            }
            Request::History { append, query } => {
                if self.search.text.trim() == query {
                    self.receive_history(result, append);
                } else {
                    self.history_loading = false;
                    self.history_dirty = false;
                    self.history(false);
                }
            }
            Request::LiveHistory => {
                self.merge_history(result, true, false);
                if !self.local_history && self.history_query.is_empty() {
                    self.load_pinned_history();
                }
            }
            Request::PinnedHistory(id) => {
                let rows = result["sessions"].as_array().map_or(&[][..], Vec::as_slice);
                let row = rows
                    .iter()
                    .find(|row| {
                        row["id"] == id || row["session_id"] == id || row["resolved_id"] == id
                    })
                    .or_else(|| {
                        // A pinned compression segment can be listed under its conversation's owner.
                        (rows.len() == 1 && rows[0]["pinned"] == true).then(|| &rows[0])
                    });
                let display_id = row
                    .and_then(|row| row["id"].as_str().or_else(|| row["session_id"].as_str()))
                    .map(str::to_owned);
                self.pin_lookup_results.insert(id, display_id);
                if let Some(row) = row {
                    self.merge_history(&json!({ "sessions": [row] }), false, true);
                }
            }
            Request::Sidebar {
                id, flag, value, ..
            } => {
                if let Some(item) = self.history.iter_mut().find(|item| item.id == id) {
                    match flag {
                        SidebarFlag::Pinned => item.pinned = value,
                        SidebarFlag::Unread => item.unread = value,
                    }
                    item.revision = result["revision"].as_u64().unwrap_or(item.revision);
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
            Request::Create { draft } => {
                let session = text(result, "session_id");
                if session.is_empty() {
                    self.failed(Request::Create { draft }, "Hermes returned no chat ID.");
                    return;
                }
                self.open_snapshot(result, "", true, tx);
                self.model_picker = false;
                self.catalog = None;
                self.draft_model = None;
                self.draft_effort = None;
                self.draft_speed = None;
                if let Some(id) = self.active_session_id() {
                    self.history.insert(
                        0,
                        HistoryItem {
                            id: id.into(),
                            source: ChatSource::desktop(),
                            activity: self.wall_time as f64 / 1000.0,
                            listed_activity: 0.0,
                            live: true,
                            stored: false,
                            pinned: false,
                            unread: false,
                            running: false,
                            revision: result["revision"].as_u64().unwrap_or_default(),
                            title: draft
                                .edit
                                .text
                                .trim()
                                .lines()
                                .next()
                                .unwrap_or("Attachment")
                                .chars()
                                .take(70)
                                .collect(),
                        },
                    );
                    self.sort_history();
                }
                self.submit(session.into(), draft, Uploaded::default());
                self.refresh_history();
            }
            Request::Snapshot {
                requested,
                events,
                opening,
            } => {
                if self.active_session_id() != Some(&requested) {
                    if let (Some(session), Some(subscription)) = (
                        result["session_id"].as_str(),
                        result["subscription_id"].as_str(),
                    ) {
                        if let Some(chat) = self.background_chats.get_mut(&requested)
                            && chat.runtime_id == session
                        {
                            chat.subscription = Some(subscription.into());
                        } else {
                            self.rpc(
                                Request::Detach,
                                "session.detach",
                                json!({"session_id": session, "subscription_id": subscription}),
                            );
                        }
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
                if let Some(generation) = steering_generation
                    && result["status"] == "queued"
                    && let Conversation::Chat(chat) = &mut self.conversation
                    && chat.generation == Some(generation)
                    && matches!(chat.turn, Turn::Running | Turn::Stopping)
                {
                    transcript::steer(
                        &mut chat.talk,
                        draft.edit.text.trim().into(),
                        self.wall_time,
                    );
                    chat.streamed = true;
                    tx.scroll_to_bottom(format!("scroll-{}", chat.talk.session));
                } else if steering_generation.is_some() && result["status"] == "rejected" {
                    if result["delivered"] == false {
                        self.restore_draft(draft);
                        self.error =
                            Some("That turn ended before Hermes received your steer.".into());
                    } else {
                        self.error = Some("Hermes could not confirm the steer.".into());
                    }
                    self.snapshot(false);
                }
                if steering_generation.is_none()
                    && (result["status"] == "terminal"
                        || result["status"] == "unknown"
                        || result["voice_stopped"] == true)
                {
                    self.snapshot(false);
                }
                self.refresh_history();
            }
            Request::UploadAttachment {
                session,
                draft,
                mut uploaded,
            } => {
                let (path, mime) = (text(result, "path"), text(result, "mime"));
                let reference = text(result, "ref_text");
                if result["attached"] == true
                    && uploaded.images.len() == draft.images.len()
                    && !reference.is_empty()
                {
                    uploaded.references.push(reference.to_owned());
                } else if result["attached"] == true
                    && uploaded.images.len() < draft.images.len()
                    && !path.is_empty()
                    && mime.starts_with("image/")
                {
                    uploaded.images.push(json!({"path": path, "mime": mime}));
                } else {
                    self.restore_draft(draft);
                    self.error = Some("Hermes could not attach the file.".into());
                    return;
                }
                self.submit(session, draft, uploaded);
            }
            Request::Interrupt { session } if self.runtime_id() == Some(&session) => {
                self.snapshot(false)
            }
            Request::Models { session } if self.runtime_id() == session.as_deref() => {
                self.catalog = Some(Catalog::from_gateway(result));
                if self.models().is_empty() && self.model_picker {
                    self.model_picker = false;
                    self.error = Some("Hermes returned no available models.".into());
                }
            }
            Request::ProfileEffort => {
                let effort = text(result, "value").trim().to_ascii_lowercase();
                self.profile_effort = (!effort.is_empty()).then_some(effort);
            }
            Request::ProfileSpeed => {
                self.profile_speed = Some(Speed::from_gateway(text(result, "value")))
            }
            Request::SwitchModel { session, model } if self.runtime_id() == Some(&session) => {
                if (result["confirm_required"] == true
                    || result["status"] == "confirmation_required")
                    && let Some(token) = result["confirm"].as_str()
                {
                    self.model_confirmation = Some(ModelConfirmation {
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
                self.next_effort = (result["status"] == "deferred").then_some(effort);
                self.snapshot(false);
            }
            Request::SetSpeed { session, speed } if self.runtime_id() == Some(&session) => {
                self.speed = result["value"].as_str().map_or(speed, Speed::from_gateway);
            }
            _ => {}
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

    fn receive_history(&mut self, result: &Value, append: bool) {
        self.history_loading = false;
        self.history_cursor = result["next_cursor"].as_str().map(str::to_owned);
        self.merge_history(result, false, append);
        if !self.local_history && !append && self.history_query.is_empty() {
            self.load_pinned_history();
        }
        if std::mem::take(&mut self.history_dirty) {
            self.history(false);
        }
    }

    fn load_pinned_history(&mut self) {
        let Some(pins) = self.sidebar_db.as_ref().and_then(sidebar_state::pinned_ids) else {
            return;
        };
        self.pin_lookup_results.retain(|id, _| pins.contains(id));
        for id in pins {
            let display_id = match self.pin_lookup_results.get(&id) {
                Some(None) => continue,
                Some(Some(display_id)) => display_id,
                None => &id,
            };
            if self.history.iter().all(|item| item.id != *display_id)
                && self.pending.values().all(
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

    fn merge_history(&mut self, result: &Value, live: bool, append: bool) {
        if self.sidebar_db.is_none() {
            self.sidebar_db = sidebar_state::open(self.profile_home.as_deref());
        }
        let connection = self.sidebar_db.as_ref();
        let page: Vec<_> = result["sessions"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|row| row["source"] != "cron")
            .filter_map(|row| {
                let listed_id = row["id"].as_str().or_else(|| row["session_id"].as_str())?;
                let id = self
                    .history_aliases
                    .get(listed_id)
                    .map_or(listed_id, String::as_str);
                let previous = self.history.iter().find(|entry| entry.id == id);
                if live
                    && row["message_count"].as_u64() == Some(0)
                    && row["running"] != true
                    && self.active_session_id() != Some(id)
                {
                    return None;
                }
                let listed_activity = row["last_active_at"]
                    .as_f64()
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
                let flags = connection
                    .filter(|_| live || !self.local_history)
                    .and_then(|db| sidebar_state::flags(db, id));
                let source = ChatSource::from_row(row)
                    .filter(|source| !source.is_generic_local())
                    .or_else(|| {
                        previous
                            .filter(|entry| entry.source.is_known())
                            .map(|entry| entry.source.clone())
                    })
                    .or_else(|| connection.and_then(|db| sidebar_state::chat_source(db, id)))
                    .or_else(|| ChatSource::from_row(row))
                    .unwrap_or_default();
                Some(HistoryItem {
                    id: id.into(),
                    source,
                    live: live || previous.is_some_and(|entry| entry.live),
                    stored: !live || previous.is_some_and(|entry| entry.stored),
                    running: if live {
                        row["running"] == true || has_running_subscription
                    } else {
                        previous.is_some_and(|entry| entry.running)
                    },
                    pinned: flags
                        .as_ref()
                        .map(|flags| flags.pinned)
                        .or_else(|| row["pinned"].as_bool())
                        .unwrap_or_else(|| previous.is_some_and(|entry| entry.pinned)),
                    unread: flags
                        .as_ref()
                        .map(|flags| flags.unread_at(listed_activity))
                        .or_else(|| row["unread"].as_bool())
                        .unwrap_or_else(|| previous.is_some_and(|entry| entry.unread)),
                    revision: flags
                        .as_ref()
                        .map(|flags| flags.revision)
                        .or_else(|| row["revision"].as_u64())
                        .unwrap_or_else(|| previous.map_or(0, |entry| entry.revision)),
                    activity: flags
                        .as_ref()
                        .map(|flags| flags.activity)
                        .or_else(|| row["last_active_at"].as_f64())
                        .or_else(|| row["started_at"].as_f64())
                        .unwrap_or_default()
                        .max(listed_activity)
                        .max(previous.map_or(0.0, |entry| entry.activity)),
                    listed_activity,
                    title: row["title"]
                        .as_str()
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
            for item in &mut self.history {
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
                if let Some(flags) = connection.and_then(|db| sidebar_state::flags(db, &item.id)) {
                    item.pinned = flags.pinned;
                    item.unread = flags.unread_at(item.listed_activity);
                    item.revision = flags.revision;
                }
            }
        } else if !append {
            for item in &mut self.history {
                item.stored = false;
            }
        }
        for row in page {
            if let Some(previous) = self.history.iter_mut().find(|old| old.id == row.id) {
                let mut row = row;
                row.stored |= live && previous.running && !row.running;
                *previous = row;
            } else {
                self.history.push(row);
            }
        }
        self.history.retain(|item| {
            item.stored
                || item.live
                || item.pinned
                || item.unread
                || active.as_deref() == Some(&item.id)
        });
        self.sort_history();
        self.update_unread();
        if let Conversation::Chat(chat) = &mut self.conversation
            && let Some(row) = self.history.iter().find(|row| row.id == chat.stored_id)
            && row.source.is_known()
            && row.source != chat.source
        {
            chat.source = row.source.clone();
            self.send_confirmation = None;
        }
    }

    fn sort_history(&mut self) {
        self.history.sort_by(|one, two| {
            two.pinned
                .cmp(&one.pinned)
                .then_with(|| two.activity.total_cmp(&one.activity))
        });
    }

    fn open_snapshot(&mut self, result: &Value, requested: &str, opening: bool, tx: &mut Tx) {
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
            && let Some(row) = self.history.iter_mut().find(|row| row.id == requested)
        {
            row.id = stored.into();
            self.history_aliases.insert(requested.into(), stored.into());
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
                    self.sidebar_db
                        .as_ref()
                        .and_then(|db| sidebar_state::chat_source(db, stored))
                        .filter(|source| !source.is_generic_local())
                })
                .or_else(|| {
                    self.history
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
            && !self.pending.values().any(|request| {
                matches!(request, Request::Replay {session, generation: replay_generation, .. }
                    if session == runtime_id && Some(*replay_generation) == generation)
            });
        if opening {
            tx.scroll_to_bottom(format!("scroll-{stored}"));
        }
        if let Some(model) = result["info"]["model"]
            .as_str()
            .filter(|name| !name.is_empty())
        {
            self.model = Some(model.into());
        }
        if let Some(provider) = result["info"]["provider"]
            .as_str()
            .filter(|name| !name.is_empty())
        {
            self.model_provider = Some(provider.into());
        }
        if let Some(effort) = result["info"]["reasoning_effort"].as_str() {
            self.effort = effort.into();
            self.effort_wire = text(&result["info"], "reasoning_effort_wire").into();
        }
        if let Some(speed) = snapshot_speed(&result["info"]) {
            self.speed = speed;
        }
        self.opening_talk = None;
        self.conversation = Conversation::Chat(Box::new(chat));
        self.refresh_find();
        // Cold resumes can omit usage even when the gateway has a measured reading.
        // Supersede old requests so a late reply cannot replace a newer snapshot.
        self.pending
            .retain(|_, op| !matches!(op, Request::ContextBreakdown(_)));
        if !requested.is_empty() && reported.is_none() {
            self.rpc(
                Request::ContextBreakdown(runtime_id.into()),
                "session.context_breakdown",
                json!({"session_id": runtime_id}),
            );
        }
        self.prune_user_messages();
        if let Some(item) = self.history.iter_mut().find(|item| item.id == stored) {
            item.running = running;
            item.source = source;
            item.revision = result["revision"].as_u64().unwrap_or(item.revision);
        }
        self.permissions.clear();
        for request in result["open_requests"].as_array().into_iter().flatten() {
            self.server_request(request);
        }
        if replay && let Some(generation) = generation {
            self.rpc(Request::Replay { session: runtime_id.into(), generation, through, incoming: Vec::new() }, "session.events.since",
                json!({"session_id": runtime_id, "last_seen": last_seen, "replay_epoch": result["replay_epoch"]}));
        }
    }

    fn resume_stream(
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

    fn failed(&mut self, operation: Request, error: &str) {
        match operation {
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
            Request::History { .. } => self.history_loading = false,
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
                self.model_picker = false;
                if !self.catalog_loaded() {
                    self.effort_picker = false;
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

    fn event(&mut self, params: &Value, tx: &mut Tx) {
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
            if let Some(entry) = self.history.iter_mut().find(|row| row.id == stored)
                && let Some(title) = data["title"].as_str()
            {
                entry.title = title.into();
            }
        }
        let background_id = self
            .background_chats
            .values()
            .find(|chat| chat.runtime_id == id || chat.stored_id == id)
            .map(|chat| chat.stored_id.clone());
        if let Some(stored) = background_id {
            self.background_event(&stored, params);
            return;
        }
        let Conversation::Chat(chat) = &mut self.conversation else {
            return;
        };
        if chat.runtime_id != id && chat.stored_id != id {
            return;
        }
        let epoch = text(params, "replay_epoch");
        if kind == "session.replay_gap"
            || (!epoch.is_empty() && !chat.epoch.is_empty() && epoch != chat.epoch)
        {
            self.snapshot(false);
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
            self.pending
                .retain(|_, op| !matches!(op, Request::ContextBreakdown(_)));
            chat.usage = Some(usage);
        }
        let mut reorder = false;
        if let Some(entry) = self.history.iter_mut().find(|row| row.id == chat.stored_id) {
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
            "message.start" => {
                if generation != chat.generation
                    || !matches!(chat.turn, Turn::Running | Turn::Stopping)
                {
                    transcript::finish(&mut chat.talk, self.wall_time);
                    chat.input = false;
                    chat.streamed = false;
                    chat.generation = generation;
                    chat.turn = Turn::Running;
                }
            }
            "session.info" => {
                if let Some(revision) = data["revision"].as_u64() {
                    chat.revision = chat.revision.max(revision);
                }
                if let Some(value) = data["model"].as_str().filter(|name| !name.is_empty()) {
                    self.model = Some(value.into());
                }
                if let Some(provider) = data["provider"].as_str().filter(|name| !name.is_empty()) {
                    self.model_provider = Some(provider.into());
                }
                if let Some(effort) = data["reasoning_effort"].as_str() {
                    self.effort = effort.into();
                    self.effort_wire = text(data, "reasoning_effort_wire").into();
                }
                if let Some(speed) = snapshot_speed(data) {
                    self.speed = speed;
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
                self.permissions.clear();
                if let Some(error) = data["error"].as_str().filter(|error| !error.is_empty()) {
                    self.error = Some(error.into());
                }

                resync = true;
            }
            "transcript.changed" | "session.updated" => {
                if kind == "session.updated"
                    && data["operation"] == "reasoning"
                    && data["status"] != "deferred"
                {
                    self.next_effort = None;
                }
                if data["operation"] != "sidebar"
                    && !matches!(chat.turn, Turn::Running | Turn::Stopping)
                {
                    resync = true;
                }
            }
            "request.cancel" | "approval.cancelled" => {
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
            "error" => {
                if let Some(error) = data["message"].as_str().or_else(|| data["error"].as_str()) {
                    self.error = Some(error.into());
                }
            }
            _ => apply_stream(chat, params, self.wall_time),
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

    fn background_event(&mut self, stored: &str, params: &Value) {
        let Some(chat) = self.background_chats.get_mut(stored) else {
            return;
        };
        if params["replay_epoch"]
            .as_str()
            .is_some_and(|epoch| epoch != chat.epoch)
            || params["execution_generation"]
                .as_u64()
                .is_some_and(|generation| Some(generation) < chat.generation)
        {
            return;
        }
        if let Some(seq) = params["seq"].as_u64() {
            if seq <= chat.sequence {
                return;
            }
            chat.sequence = seq;
        }
        if let Some(usage) = ContextUsage::parse(&params["payload"]["usage"]) {
            chat.usage = Some(usage);
        }
        match text(params, "type") {
            "message.start" => {
                transcript::finish(&mut chat.talk, self.wall_time);
                chat.turn = Turn::Running;
                chat.generation = params["execution_generation"].as_u64();
                chat.input = false;
                chat.streamed = false;
                if let Some(entry) = self.history.iter_mut().find(|row| row.id == stored) {
                    entry.running = true;
                    entry.activity = entry.activity.max(self.wall_time as f64 / 1000.0);
                    self.sort_history();
                }
            }
            "message.complete" => {
                let chat = self
                    .background_chats
                    .remove(stored)
                    .expect("known background chat");
                self.prune_user_messages();
                if let Some(entry) = self.history.iter_mut().find(|row| row.id == stored) {
                    entry.running = false;
                    entry.stored = true;
                }
                #[cfg(windows)]
                if matches!(chat.turn, Turn::Running | Turn::Starting) {
                    self.notify_completion(stored, &params["payload"]);
                }
                self.mark_background_reply(stored);
                self.detach(&chat);
                self.refresh_history();
            }
            "session.info" => apply_pending(chat, &params["payload"]["pending"], self.wall_time),
            _ => apply_stream(chat, params, self.wall_time),
        }
    }
}

fn snapshot_speed(info: &Value) -> Option<Speed> {
    info["service_tier"]
        .as_str()
        .map(Speed::from_gateway)
        .or_else(|| {
            info["fast"]
                .as_bool()
                .map(|fast| if fast { Speed::Fast } else { Speed::Normal })
        })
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

impl TimelineHost for Desktop {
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
    desktop.waker = Some(waker);
    if preview {
        desktop.link = Link::Preview;
    } else {
        desktop.connect();
        desktop.set_profile(sidebar_state::startup_profile());
        desktop.sidebar_db = sidebar_state::open(desktop.profile_home.as_deref());
        desktop.history(false);
    }
}

pub fn poll(desktop: &mut Desktop, now: f64, tx: &mut Tx) -> bool {
    desktop.clock = now;
    desktop.wall_time = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64;
    let mut changed = false;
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
        } else {
            tx.wake_after(Duration::from_secs_f64(due - now));
        }
    }
    if let Some(due) = desktop.search_due {
        if now >= due {
            desktop.search_due = None;
            if desktop.history_query != desktop.search.text.trim() {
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
        if now >= desktop.live_history_due {
            desktop.live_history();
        }
        tx.wake_after(Duration::from_secs_f64(
            (desktop.live_history_due - now).max(0.0),
        ));
    }
    if changed && let Some(wake) = &desktop.waker {
        wake();
    }
    changed | session_view::poll(desktop, now, tx)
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
    } else if event.key == Key::Escape && (desktop.model_picker || desktop.effort_picker) {
        desktop.model_picker = false;
        desktop.effort_picker = false;
    } else {
        return event.key == Key::Escape && desktop.stop();
    }
    true
}

#[cfg(test)]
mod composer_tests {
    use super::*;

    #[test]
    fn new_chat_and_existing_chat_keep_separate_drafts() {
        let profile = std::env::temp_dir().join(Uuid::new_v4().to_string());
        std::fs::create_dir(&profile).unwrap();
        {
            let mut app = Desktop::new();
            app.set_profile(Some(profile.clone()));
            app.draft.edit = TextEdit::new("Unsent\nmessage");
            app.save_due = Some(1.0);
            app.draft.attach(Path::new("README.md")).unwrap();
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
            Request::Create {
                draft: ComposerDraft::default(),
            },
        );
        assert!(!app.follow_notification());
        app.pending.clear();
        app.draft.edit = TextEdit::new("Keep this draft");
        assert!(app.follow_notification());
        assert!(!app.follow_notification());
        assert!(app.has_draft(""));
        assert_eq!(app.active_session_id(), Some("finished"));
        let requests: Vec<_> = commands.try_iter().collect();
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
        let request = commands.try_recv().unwrap();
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
        let stale = commands.try_recv().unwrap();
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

    #[test]
    fn mixed_attachments_keep_images_and_documents_separate() {
        let mut draft = ComposerDraft::default();
        assert!(draft.attach(Path::new("assets")).is_err());
        draft.attach(Path::new("README.md")).unwrap();
        draft.attach(Path::new("README.md")).unwrap();
        assert!(draft.has_content());
        draft.attach(Path::new("assets/hermes-rune.png")).unwrap();
        assert_eq!(draft.images[0].attachment.name, "hermes-rune.png");
        assert_eq!(draft.files.len(), 1);
    }
}
