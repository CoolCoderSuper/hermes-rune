use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

use rune::{NativeView, TextEdit, Tx, Waker, WindowHandle};
use serde_json::{Value, json};
use url::Url;
use uuid::Uuid;
use webview2_com::Microsoft::Web::WebView2::Win32::{
    COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED,
    COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED,
};
use webview2_com::{
    ContentLoadingEventHandler, DocumentTitleChangedEventHandler, HistoryChangedEventHandler,
    NavigationCompletedEventHandler, NavigationStartingEventHandler,
    NewWindowRequestedEventHandler, ProcessFailedEventHandler, take_pwstr,
};

mod preview;
mod webview;
use preview::{PageNote, PreviewResult};
use webview::{Factory, Opened, WebView};

enum PageLoadEvent {
    Started,
    Finished,
}

enum Event {
    Navigating(u64, String),
    Page(u64, PageLoadEvent, String),
    ProcessExited(u64, bool),
    History(u64),
    Title(u64, String),
    Open(u64, String),
    Answer(Value),
    Preview(PreviewResult),
    File(u64, Option<String>),
}

pub struct Tab {
    pub id: u64,
    pub title: String,
    // The WebView must close before the child window it is hosted in.
    view: Option<WebView>,
    visible: bool,
    ready: bool,
    pub slot: NativeView,
    pending: Option<String>,
    current: Option<String>,
    destination: Option<String>,
    file: Option<PathBuf>,
    file_pending: bool,
    owner: Option<String>,
    agent_opened: bool,
    notes: Vec<PageNote>,
    script_key: String,
    generation: Rc<Cell<u64>>,
    pub back: bool,
    pub forward: bool,
    pub loading: bool,
    pub problem: Option<&'static str>,
}

#[derive(Clone, PartialEq, Eq)]
struct Document {
    tab: u64,
    url: String,
    generation: u64,
}

#[derive(Default)]
pub struct VaultPicker {
    pub open: bool,
    pub loading: bool,
    pub logins: Vec<VaultLogin>,
    pub locked: Vec<VaultSource>,
    pub unlocking: Option<VaultSource>,
    pub password: TextEdit,
    request: u64,
}

pub struct VaultLogin {
    pub id: String,
    pub label: String,
    pub identifier: String,
}

#[derive(Clone)]
pub struct VaultSource {
    pub name: String,
    pub label: String,
}

struct Fill {
    token: String,
    document: Document,
    expires: Instant,
}

pub struct Browser {
    pub open: bool,
    window: Option<WindowHandle>,
    pub address: TextEdit,
    pub error: Option<&'static str>,
    pub notice: Option<&'static str>,
    pub tabs: Vec<Tab>,
    pub active: u64,
    pub options: bool,
    pub vault: VaultPicker,
    pub annotation: preview::Annotation,
    session: Option<String>,
    fill: Option<Fill>,
    next_id: u64,
    factory: Factory,
    warm_view: Option<(Instant, WebView)>,
    events: Receiver<Event>,
    sender: Sender<Event>,
    pub answers: Vec<Value>,
}

impl Default for Browser {
    fn default() -> Self {
        let (sender, events) = mpsc::channel();
        let data = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir)
            .join("HermesRune")
            .join("Browser");
        Self {
            open: false,
            window: None,
            address: TextEdit::default(),
            error: None,
            notice: None,
            tabs: Vec::new(),
            active: 0,
            options: false,
            vault: VaultPicker::default(),
            annotation: preview::Annotation::default(),
            session: None,
            fill: None,
            next_id: 0,
            factory: Factory::new(data),
            warm_view: None,
            events,
            sender,
            answers: Vec::new(),
        }
    }
}

impl Browser {
    pub fn tab(&self) -> Option<&Tab> {
        self.tabs.iter().find(|tab| tab.id == self.active)
    }

    pub fn detached(&self) -> bool {
        self.window.is_some()
    }

    fn tab_mut(&mut self, id: u64) -> Option<&mut Tab> {
        self.tabs.iter_mut().find(|tab| tab.id == id)
    }

    fn reset_controls(&mut self) {
        self.error = None;
        self.options = false;
        self.reset_page_controls();
    }

    fn reset_page_controls(&mut self) {
        self.notice = None;
        self.close_vault();
        self.fill = None;
        self.cancel_annotation();
    }

    pub fn toggle(&mut self, tx: &mut Tx) {
        if let Some(window) = &self.window {
            window.focus();
        } else if self.open {
            self.hide();
        } else if self.tabs.is_empty() {
            self.new_tab(tx);
        } else {
            self.open = true;
        }
    }

    pub fn hide(&mut self) {
        self.open = false;
        self.hide_active_view();
        self.reset_controls();
        if let Some(window) = &self.window {
            window.close();
        }
    }

    pub fn toggle_detached(&mut self, tx: &mut Tx) {
        self.reset_controls();
        self.hide_active_view();
        if let Some(window) = &self.window {
            window.close();
            return;
        }
        self.window = Some(
            tx.open_shared_window(
                rune::SharedWindowSpec::new(
                    "browser",
                    "Hermes Rune Browser",
                    (920.0, 700.0),
                    crate::ui::browser_window,
                )
                .min_size((330.0, 260.0))
                .on_close(|desktop, _| desktop.browser.window_closed())
                .on_open_failed(|desktop, _, _| {
                    desktop.browser.window_closed();
                    desktop.browser.error = Some("Could not open a browser window.");
                }),
            ),
        );
    }

    fn window_closed(&mut self) {
        self.hide_active_view();
        self.window = None;
        self.reset_controls();
    }

    fn hide_active_view(&mut self) {
        if let Some(tab) = self.tab_mut(self.active) {
            tab.set_visible(false);
        }
    }

    pub fn new_tab(&mut self, tx: &mut Tx) {
        self.add_tab(None, false);
        tx.focus("browser-address", true);
    }

    fn add_tab(&mut self, url: Option<Url>, background: bool) {
        let file = url.as_ref().and_then(local_path);
        self.open = true;
        self.next_id += 1;
        let id = self.next_id;
        self.tabs.push(Tab {
            id,
            title: url
                .as_ref()
                .and_then(Url::host_str)
                .filter(|host| !host.is_empty())
                .or_else(|| file.as_ref()?.file_name()?.to_str())
                .unwrap_or("New tab")
                .into(),
            view: None,
            visible: false,
            ready: false,
            slot: NativeView::new(),
            pending: url.map(Into::into),
            current: None,
            destination: None,
            file,
            file_pending: false,
            owner: self.session.clone(),
            agent_opened: false,
            notes: Vec::new(),
            script_key: format!("__rune_preview_{}", Uuid::new_v4().simple()),
            generation: Rc::new(Cell::new(0)),
            back: false,
            forward: false,
            loading: false,
            problem: None,
        });
        if !background || self.tabs.len() == 1 {
            self.select(id);
        }
    }

    pub fn select(&mut self, id: u64) {
        self.reset_controls();
        if id != self.active {
            self.hide_active_view();
        }
        self.active = id;
        self.sync_address();
    }

    pub fn close_tab(&mut self, id: u64) {
        let Some(index) = self.tabs.iter().position(|tab| tab.id == id) else {
            return;
        };
        let mut closed = self.tabs.remove(index);
        closed.set_visible(false);
        if let Some(view) = closed.view.take() {
            self.keep_browser_warm(view);
        }
        if self.tabs.is_empty() {
            self.active = 0;
            self.hide();
        } else if id == self.active {
            self.select(self.tabs[index.min(self.tabs.len() - 1)].id);
        }
    }

    fn keep_browser_warm(&mut self, view: WebView) {
        if self.warm_view.is_none()
            && !self.tabs.iter().any(|tab| tab.view.is_some())
            && view.load_url("about:blank").is_ok()
        {
            // A parked, blank view lets the next tab reuse the WebView2 process.
            self.warm_view = Some((Instant::now() + Duration::from_secs(12), view));
        }
    }

    pub fn open_link(&mut self, value: &str, background: bool) -> bool {
        let Some(url) = web_url(value).or_else(|| {
            let url = Url::parse(value.trim()).ok()?;
            local_path(&url).map(|_| url)
        }) else {
            return false;
        };
        self.open_target(url, background);
        true
    }

    fn open_target(&mut self, url: Url, background: bool) {
        if !background
            && let Some(tab) = self.tabs.iter().find(|tab| {
                tab.owner == self.session
                    && tab.pending.as_deref().or(tab.current.as_deref()) == Some(url.as_str())
            })
        {
            self.open = true;
            self.select(tab.id);
        } else {
            self.add_tab(Some(url), background);
        }
        if !background && let Some(window) = &self.window {
            window.focus();
        }
    }

    pub fn submit_address(&mut self) {
        let input = self.address.text.trim();
        if input.is_empty() {
            return;
        }
        if let Some(path) = file_target(input) {
            self.open_file(path);
            return;
        }
        let url = web_url(input).or_else(|| {
            if input.contains("://") || input.chars().any(char::is_whitespace) {
                return None;
            }
            let candidate = web_url(&format!("https://{input}"))?;
            let local = candidate.host_str().is_some_and(|host| {
                matches!(host, "localhost" | "0.0.0.0" | "[::1]")
                    || host
                        .parse::<std::net::Ipv4Addr>()
                        .is_ok_and(|ip| ip.is_loopback())
            });
            if local {
                web_url(&format!("http://{input}"))
            } else {
                Some(candidate)
            }
        });
        let Some(url) = url else {
            self.error = Some("Enter a web address or a local file path.");
            return;
        };
        if self
            .tab()
            .is_some_and(|tab| tab.file.is_some() || tab.owner != self.session)
        {
            self.add_tab(Some(url), false);
            return;
        }
        self.reset_controls();
        self.address = TextEdit::new(url.as_str());
        if let Some(tab) = self.tab_mut(self.active) {
            tab.pending = Some(url.into());
            tab.problem = None;
        }
    }

    pub fn open_file(&mut self, path: PathBuf) {
        let Some(url) = Url::from_file_path(&path)
            .ok()
            .filter(|url| local_path(url).is_some())
        else {
            self.error = Some("Choose a file on this computer.");
            return;
        };
        self.open_target(url, false);
    }

    pub fn current_url(&self) -> Option<&str> {
        let tab = self.tab()?;
        tab.current.as_deref().or(tab.destination.as_deref())
    }

    pub fn current_file(&self) -> Option<&std::path::Path> {
        self.tab()?.file.as_deref()
    }

    fn sync_address(&mut self) {
        let url = self.tab().and_then(|tab| {
            tab.pending
                .as_deref()
                .or(tab.destination.as_deref())
                .or(tab.current.as_deref())
        });
        self.address = TextEdit::new(url.unwrap_or_default());
    }

    pub fn reload_or_stop(&mut self) {
        self.reset_controls();
        let Some(tab) = self.tab_mut(self.active) else {
            return;
        };
        tab.problem = None;
        if tab.view.is_none() {
            tab.pending = tab.destination.clone().or_else(|| tab.current.clone());
            return;
        }
        if tab.file.as_deref().is_some_and(preview::source_file) {
            tab.pending.clone_from(&tab.current);
            return;
        }
        let Some(view) = &tab.view else { return };
        if tab.loading {
            // WebView2 is owned and accessed on Rune's window thread.
            let _ = unsafe { view.webview().Stop() };
            tab.loading = false;
        } else if view.reload().is_err() {
            self.error = Some("Could not reload this page.");
        }
    }

    pub fn navigate_history(&mut self, back: bool) {
        self.reset_controls();
        if let Some(view) = self.tab().and_then(|tab| tab.view.as_ref()) {
            let core = view.webview();
            let _ = unsafe {
                if back {
                    core.GoBack()
                } else {
                    core.GoForward()
                }
            };
        }
    }

    pub fn devtools(&mut self) {
        self.options = false;
        if let Some(view) = self.tab().and_then(|tab| tab.view.as_ref()) {
            let _ = unsafe { view.webview().OpenDevToolsWindow() };
        }
    }

    pub fn poll(&mut self, waker: &Waker, tx: &mut Tx) -> bool {
        let mut changed = false;
        while let Ok(event) = self.events.try_recv() {
            match event {
                Event::Navigating(id, url) => {
                    if let Some(tab) = self.tab_mut(id).filter(|tab| tab.view.is_some()) {
                        tab.loading = true;
                        tab.problem = None;
                        tab.notes.clear();
                        if url != "about:blank" {
                            tab.destination = Some(url);
                        }
                    }
                    if id == self.active {
                        self.reset_page_controls();
                    }
                }
                Event::Page(id, state, url) => {
                    if let Some(tab) = self.tab_mut(id).filter(|tab| tab.view.is_some()) {
                        if tab.file.is_some() || url != "about:blank" {
                            tab.ready = true;
                        }
                        if matches!(state, PageLoadEvent::Finished) {
                            tab.loading = false;
                            tab.update_page();
                            if let Some(url) = &tab.current {
                                tab.destination = Some(url.clone());
                            }
                        }
                        if id == self.active
                            && !self.address.focused
                            && self.current_url().is_some()
                        {
                            self.sync_address();
                        }
                    }
                }
                Event::ProcessExited(id, browser_exited) => {
                    if browser_exited {
                        self.warm_view = None;
                        self.factory.reset();
                    }
                    for tab in self
                        .tabs
                        .iter_mut()
                        .filter(|tab| tab.view.is_some() && (browser_exited || tab.id == id))
                    {
                        tab.set_visible(false);
                        tab.view = None;
                        tab.loading = false;
                        tab.ready = false;
                        tab.pending = None;
                        tab.problem = Some("The browser page stopped. Reload to reopen it.");
                        tab.generation.set(tab.generation.get() + 1);
                    }
                    if browser_exited || id == self.active {
                        self.reset_page_controls();
                    }
                }
                Event::Title(id, title) => {
                    if let Some(tab) = self.tab_mut(id)
                        && tab.file.is_none()
                        && !title.trim().is_empty()
                    {
                        tab.title = title;
                    }
                }
                Event::History(id) => {
                    if let Some(tab) = self.tab_mut(id) {
                        let previous_url = tab.current.clone();
                        tab.update_page();
                        if tab.current != previous_url && id == self.active {
                            self.reset_page_controls();
                            if !self.address.focused {
                                self.sync_address();
                            }
                        }
                    }
                }
                Event::Open(id, url)
                    if self.open
                        && self
                            .tabs
                            .iter()
                            .any(|tab| tab.id == id && tab.owner == self.session) =>
                {
                    self.open_link(&url, true);
                }
                Event::Open(_, _) => {}
                Event::Answer(response) => self.answers.push(response),
                Event::Preview(result) => self.preview_result(result, waker, tx),
                Event::File(id, html) => {
                    if let Some(tab) = self.tab_mut(id) {
                        tab.file_pending = false;
                        if let Some(view) = &tab.view {
                            let failure =
                                "<meta charset=utf-8><p>This file could not be previewed.</p>";
                            let _ = view.load_html(html.as_deref().unwrap_or(failure));
                        }
                    }
                }
            }
            changed = true;
        }
        if let Some(opened) = self.factory.poll() {
            match opened {
                Opened::Environment(id, result) => {
                    if result.is_err()
                        && let Some(tab) = self.tab_mut(id)
                    {
                        tab.mount_failed();
                    }
                }
                Opened::Controller(id, result) => {
                    let sender = self.sender.clone();
                    if let Some(tab) = self.tab_mut(id) {
                        match result.and_then(|view| tab.install(view, &sender, waker)) {
                            Ok(view) => {
                                tab.view = Some(view);
                                self.warm_view = None;
                            }
                            Err(_) => tab.mount_failed(),
                        }
                    } else if let Ok(view) = result {
                        self.keep_browser_warm(view);
                    }
                }
            }
            changed = true;
        }
        if let Some(remaining) = self.factory.remaining() {
            tx.wake_after(remaining);
        }
        if let Some((until, _)) = &self.warm_view {
            let remaining = until.saturating_duration_since(Instant::now());
            if remaining.is_zero() && !self.factory.busy() {
                self.warm_view = None;
            } else if !remaining.is_zero() {
                tx.wake_after(remaining);
            }
        }
        if !self.open {
            return changed;
        }
        let Some(index) = self.tabs.iter().position(|tab| tab.id == self.active) else {
            return changed;
        };
        let tab = &mut self.tabs[index];
        if tab.view.is_none()
            && tab.pending.is_some()
            && tab.problem.is_none()
            && !self.factory.busy()
        {
            if !tab.slot.in_window() {
                tx.wake_after(Duration::from_millis(32));
                return changed;
            }
            if self.factory.start(tab.id, &tab.slot, waker).is_err() {
                tab.mount_failed();
            }
            if let Some(remaining) = self.factory.remaining() {
                tx.wake_after(remaining);
            }
            changed = true;
        }
        if tab.slot.in_window() {
            tab.set_visible(tab.ready && self.vault.unlocking.is_none());
        }
        if let Some(view) = &tab.view
            && let Some(url) = tab.pending.take()
        {
            tab.destination = Some(url.clone());
            tab.loading = true;
            if let Some(path) = tab.file.as_ref().filter(|path| preview::source_file(path)) {
                tab.current = Some(url);
                if !tab.file_pending {
                    tab.file_pending = true;
                    preview::load_source(path.clone(), tab.id, self.sender.clone(), waker.clone());
                }
            } else if view.load_url(&url).is_err() {
                tab.loading = false;
                tab.problem = Some("Could not open this page.");
            }
            changed = true;
        }
        changed | self.poll_annotation(waker, tx)
    }

    pub fn open_vault(&mut self) -> Option<u64> {
        self.cancel_annotation();
        if self.vault.open || self.document().is_none() {
            self.close_vault();
            return None;
        }
        self.vault.open = true;
        self.options = false;
        self.notice = None;
        Some(self.refresh_vault())
    }

    pub fn can_use_vault(&self) -> bool {
        self.document().is_some()
    }

    pub fn close_vault(&mut self) {
        let request = self.vault.request;
        self.vault = VaultPicker {
            request,
            ..VaultPicker::default()
        };
    }

    fn refresh_vault(&mut self) -> u64 {
        self.vault.loading = true;
        self.vault.logins.clear();
        self.vault.locked.clear();
        self.vault.request += 1;
        self.vault.request
    }

    pub fn vault_sources(&mut self, request: u64, result: &Value) {
        if !self.vault.open || self.vault.request != request {
            return;
        }
        self.vault.locked = result["sources"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|source| {
                source["needs_unlock"] == true
                    && source["enabled"] == true
                    && source["installed"] == true
                    && source["unlocked"] == false
            })
            .filter_map(|source| {
                Some(VaultSource {
                    name: source["name"].as_str()?.to_owned(),
                    label: source["display_name"].as_str()?.to_owned(),
                })
            })
            .collect();
    }

    pub fn choose_vault_source(&mut self, source: VaultSource, tx: &mut Tx) {
        self.vault.password = TextEdit::default().secure();
        self.vault.unlocking = Some(source);
        self.error = None;
        tx.focus("vault-password", true);
    }

    pub fn cancel_vault_unlock(&mut self) {
        self.vault.password = TextEdit::default().secure();
        self.vault.unlocking = None;
    }

    pub fn take_vault_unlock(&mut self) -> Option<(u64, Value)> {
        let source = self.vault.unlocking.as_ref()?;
        if self.vault.password.text.is_empty() || !self.vault.open || self.vault.loading {
            return None;
        }
        let params = json!({"name": source.name, "password": self.vault.password.text});
        self.vault.password = TextEdit::default().secure();
        self.vault.loading = true;
        Some((self.vault.request, params))
    }

    pub fn finish_vault_unlock(&mut self, request: u64, unlocked: bool) -> Option<u64> {
        if !self.vault.open || self.vault.request != request {
            return None;
        }
        self.vault.loading = false;
        if unlocked {
            self.error = None;
            self.cancel_vault_unlock();
            Some(self.refresh_vault())
        } else {
            if self.vault.unlocking.is_some() {
                self.error = Some("Could not unlock this password manager.");
            }
            None
        }
    }

    pub fn vault_list(&mut self, request: u64, result: Option<&Value>) {
        if !self.vault.open || self.vault.request != request {
            return;
        }
        self.vault.loading = false;
        let Some(result) = result else {
            self.close_vault();
            self.error = Some("Could not load Hermes Vault.");
            return;
        };
        let Some(origin) = self
            .current_url()
            .and_then(web_url)
            .map(|url| url.origin().ascii_serialization())
        else {
            return;
        };
        self.vault.logins = result["items"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|item| {
                item["kind"] == "login"
                    && (item["origin"] == origin
                        || item["allowed_origins"]
                            .as_array()
                            .is_some_and(|origins| origins.iter().any(|url| *url == origin)))
            })
            .filter_map(|item| {
                Some(VaultLogin {
                    id: item["id"].as_str()?.to_owned(),
                    label: item["label"].as_str()?.to_owned(),
                    identifier: item["identifier"].as_str().unwrap_or_default().to_owned(),
                })
            })
            .collect();
    }

    pub fn begin_fill(&mut self, handle: &str) -> Option<String> {
        if !self.vault.open || !self.vault.logins.iter().any(|login| login.id == handle) {
            return None;
        }
        let document = self.document()?;
        let token = Uuid::new_v4().to_string();
        self.close_vault();
        self.notice = Some("Filling from Hermes Vault…");
        self.fill = Some(Fill {
            token: token.clone(),
            document,
            expires: Instant::now() + Duration::from_secs(60),
        });
        Some(token)
    }

    pub fn finish_fill(&mut self, token: &str, success: bool) {
        if self.fill.as_ref().is_some_and(|fill| fill.token == token) {
            self.fill = None;
            self.notice = Some(if success {
                "Login filled"
            } else {
                "Hermes Vault could not fill this page."
            });
        }
    }

    pub fn disconnect_vault(&mut self) {
        if self.vault.open || self.fill.is_some() {
            self.reset_controls();
            self.error = Some("Reconnect to Hermes to use Vault.");
        }
        self.answers.clear();
    }

    pub fn vault_request(&self, request: &Value, waker: &Waker) -> Option<Value> {
        let id = &request["id"];
        let params = &request["params"];
        let vault = &params["vault"];
        let decline = || {
            Some(json!({
                "jsonrpc": "2.0", "id": id,
                "error": {"code": 4404, "message": "This window cannot answer the preview request."}
            }))
        };
        let reply = |result: Value| {
            json!({
                "jsonrpc": "2.0", "id": id, "result": {"value": result.to_string()}
            })
        };
        let Some(fill) = &self.fill else {
            return decline();
        };
        if request["method"] != "preview.act"
            || params["action"] != "vault"
            || params["session_id"]
                .as_str()
                .is_some_and(|sid| !sid.is_empty())
            || vault["target"] != fill.token
            || Instant::now() > fill.expires
        {
            return decline();
        }
        if vault["operation"] == "close" {
            return Some(reply(json!({"success": true})));
        }
        let Some(document) = self.document() else {
            return decline();
        };
        let Some(expression) = vault["expression"].as_str() else {
            return decline();
        };
        if vault["operation"] != "evaluate"
            || document.tab != fill.document.tab
            || document.generation != fill.document.generation
            || document.url != fill.document.url
        {
            return decline();
        }
        let Some(view) = self.tab().and_then(|tab| tab.view.as_ref()) else {
            return decline();
        };
        let url = json!(document.url);
        // Only the gateway reply to the user's selection can run on the pinned document.
        let script = format!(
            "(() => {{ if (location.href !== {url}) return null; try {{ return ({expression}); }} catch (_) {{ return null; }} }})()"
        );
        let id = id.clone();
        let sender = self.sender.clone();
        let wake = waker.clone();
        if view.evaluate_script_with_callback(&script, move |raw| {
            let answer: Value = serde_json::from_str(&raw).unwrap_or(Value::Null);
            let _ = sender.send(Event::Answer(json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {"value": json!({"success": !answer.is_null(), "result": answer}).to_string()}
            })));
            wake();
        }).is_ok() {
            None
        } else {
            decline()
        }
    }

    fn document(&self) -> Option<Document> {
        let tab = self.tab()?;
        let view = tab.view.as_ref()?;
        if !self.open || !tab.ready || tab.loading || tab.pending.is_some() || tab.file.is_some() {
            return None;
        }
        let url = web_url(&view.url().ok()?)?;
        if tab.current.as_deref() != Some(url.as_str()) {
            return None;
        }
        Some(Document {
            tab: tab.id,
            url: url.into(),
            generation: tab.generation.get(),
        })
    }
}

impl Tab {
    fn mount_failed(&mut self) {
        self.destination = self.pending.take();
        self.loading = false;
        self.problem = Some("Could not start the browser. Reload to retry.");
    }

    pub fn needs_view(&self) -> bool {
        self.view.is_some() || self.pending.is_some()
    }

    fn set_visible(&mut self, visible: bool) {
        if self.visible != visible
            && let Some(view) = &self.view
            && view.set_visible(visible).is_ok()
        {
            self.visible = visible;
        }
    }

    fn install(
        &self,
        view: WebView,
        sender: &Sender<Event>,
        waker: &Waker,
    ) -> windows::core::Result<WebView> {
        let id = self.id;
        let generation = self.generation.clone();
        let page = sender.clone();
        let wake_page = waker.clone();
        let navigation = page.clone();
        let wake_navigation = wake_page.clone();
        let titles = sender.clone();
        let wake_title = waker.clone();
        let local = self
            .file
            .as_ref()
            .and_then(|path| Url::from_file_path(path).ok());
        let finished = page.clone();
        let wake_finished = wake_page.clone();
        let history = sender.clone();
        let wake_history = waker.clone();
        let windows = sender.clone();
        let wake_window = waker.clone();
        let core = view.webview();
        let failures = sender.clone();
        let wake_failure = waker.clone();
        // These callbacks run on the same window thread as the view.
        unsafe {
            core.add_NavigationStarting(
                &NavigationStartingEventHandler::create(Box::new(move |_, args| {
                    let Some(args) = args else { return Ok(()) };
                    let mut uri = Default::default();
                    args.Uri(&mut uri)?;
                    let url = take_pwstr(uri);
                    let allowed = url == "about:blank"
                        || match &local {
                            Some(file) => Url::parse(&url).ok().is_some_and(|mut url| {
                                url.set_fragment(None);
                                &url == file
                            }),
                            None => web_url(&url).is_some(),
                        };
                    args.SetCancel(!allowed)?;
                    if allowed {
                        generation.set(generation.get() + 1);
                        let _ = navigation.send(Event::Navigating(id, url));
                        wake_navigation();
                    }
                    Ok(())
                })),
                &mut 0,
            )?;
            core.add_ContentLoading(
                &ContentLoadingEventHandler::create(Box::new(move |core, _| {
                    if let Some(core) = core {
                        let _ = page.send(Event::Page(
                            id,
                            PageLoadEvent::Started,
                            webview::source(&core)?,
                        ));
                        wake_page();
                    }
                    Ok(())
                })),
                &mut 0,
            )?;
            core.add_NavigationCompleted(
                &NavigationCompletedEventHandler::create(Box::new(move |core, _| {
                    if let Some(core) = core {
                        let _ = finished.send(Event::Page(
                            id,
                            PageLoadEvent::Finished,
                            webview::source(&core)?,
                        ));
                        wake_finished();
                    }
                    Ok(())
                })),
                &mut 0,
            )?;
            core.add_DocumentTitleChanged(
                &DocumentTitleChangedEventHandler::create(Box::new(move |core, _| {
                    if let Some(core) = core {
                        let mut title = Default::default();
                        core.DocumentTitle(&mut title)?;
                        let _ = titles.send(Event::Title(id, take_pwstr(title)));
                        wake_title();
                    }
                    Ok(())
                })),
                &mut 0,
            )?;
            core.add_ProcessFailed(
                &ProcessFailedEventHandler::create(Box::new(move |_, args| {
                    if let Some(args) = args {
                        let mut kind = Default::default();
                        args.ProcessFailedKind(&mut kind)?;
                        let browser =
                            kind == COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED;
                        if browser || kind == COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED
                        {
                            let _ = failures.send(Event::ProcessExited(id, browser));
                            wake_failure();
                        }
                    }
                    Ok(())
                })),
                &mut 0,
            )?;
            core.add_HistoryChanged(
                &HistoryChangedEventHandler::create(Box::new(move |_, _| {
                    let _ = history.send(Event::History(id));
                    wake_history();
                    Ok(())
                })),
                &mut 0,
            )?;
            core.add_NewWindowRequested(
                &NewWindowRequestedEventHandler::create(Box::new(move |_, args| {
                    if let Some(args) = args {
                        args.SetHandled(true)?;
                        let mut user_initiated = Default::default();
                        args.IsUserInitiated(&mut user_initiated)?;
                        if user_initiated.as_bool() {
                            let mut uri = Default::default();
                            args.Uri(&mut uri)?;
                            let url = take_pwstr(uri);
                            if web_url(&url).is_some() {
                                let _ = windows.send(Event::Open(id, url));
                                wake_window();
                            }
                        }
                    }
                    Ok(())
                })),
                &mut 0,
            )?;
        }
        Ok(view)
    }

    fn update_page(&mut self) {
        let Some(view) = &self.view else { return };
        self.current = if let Some(file) = &self.file {
            Url::from_file_path(file).ok().map(Into::into)
        } else {
            view.url()
                .ok()
                .and_then(|url| web_url(&url))
                .map(Into::into)
        };
        let (mut back, mut forward) = (Default::default(), Default::default());
        let core = view.webview();
        unsafe {
            self.back = core.CanGoBack(&mut back).is_ok() && back.as_bool();
            self.forward = core.CanGoForward(&mut forward).is_ok() && forward.as_bool();
        }
    }
}

fn web_url(value: &str) -> Option<Url> {
    let url = Url::parse(value.trim()).ok()?;
    (matches!(url.scheme(), "http" | "https")
        && url.host().is_some()
        && url.username().is_empty()
        && url.password().is_none())
    .then_some(url)
}

fn local_path(url: &Url) -> Option<PathBuf> {
    let path = url.to_file_path().ok()?;
    // File previews use drive paths. Remote shares and Windows device paths
    // are outside the browser's local-file navigation.
    matches!(path.components().next(), Some(std::path::Component::Prefix(prefix))
        if matches!(prefix.kind(), std::path::Prefix::Disk(_)))
    .then_some(path)
}

fn file_target(input: &str) -> Option<PathBuf> {
    if let Ok(url) = Url::parse(input)
        && url.scheme() == "file"
    {
        return local_path(&url);
    }
    let path = PathBuf::from(input.trim_matches('"'));
    let url = Url::from_file_path(&path).ok()?;
    local_path(&url)
}
