use std::io::Read;
use std::path::Path;

use base64::{Engine, engine::general_purpose::STANDARD};
use pulldown_cmark::{Event as Markdown, Options, Parser, html};
use webview2_com::{CallDevToolsProtocolMethodCompletedHandler, CoTaskMemPWSTR};

use super::*;

#[derive(Default)]
pub struct Annotation {
    document: Option<Document>,
    pub target: Option<String>,
    selector: String,
    pub text: TextEdit,
    reading: bool,
    next_read: Option<Instant>,
    capture: Option<(Uuid, Instant)>,
    image: Option<Vec<u8>>,
}

impl Annotation {
    pub fn active(&self) -> bool {
        self.document.is_some()
    }

    pub fn capturing(&self) -> bool {
        self.capture.is_some()
    }
}

pub(super) struct PageNote {
    label: String,
    selector: String,
    text: String,
    image: Option<Vec<u8>>,
}

pub(super) enum PreviewResult {
    Annotation(Document, Value),
    Crop(Uuid, Option<Vec<u8>>),
    Agent {
        document: Document,
        session: String,
        id: Value,
        result: Value,
    },
}

const SCRIPT: &str = include_str!("preview.js");

impl Browser {
    pub fn set_session(&mut self, session: Option<&str>) {
        if self.session.as_deref() != session {
            self.reset_controls();
            self.session = session.map(str::to_owned);
        }
    }

    pub fn can_annotate(&self) -> bool {
        self.owned_tab() && self.document().is_some()
    }

    fn owned_tab(&self) -> bool {
        self.open && self.tab().is_some_and(|tab| tab.owner == self.session)
    }

    pub fn notes_count(&self) -> usize {
        if self.owned_tab() {
            self.tab().map_or(0, |tab| tab.notes.len())
        } else {
            0
        }
    }

    pub fn toggle_annotation(&mut self) {
        if self.annotation.active() {
            self.cancel_annotation();
            return;
        }
        if !self.owned_tab() || self.notes_count() >= 30 {
            return;
        }
        let Some(document) = self.document() else {
            return;
        };
        self.close_vault();
        self.options = false;
        if self.run_preview(&document, &json!({"action": "begin-note"}), |_| {}) {
            self.annotation.document = Some(document);
        }
    }

    pub fn cancel_annotation(&mut self) {
        if let Some(document) = self.annotation.document.take() {
            self.run_preview(&document, &json!({"action": "cancel-note"}), |_| {});
        }
        self.annotation = Annotation::default();
    }

    pub fn save_annotation(&mut self) {
        let Some(document) = self.annotation.document.clone() else {
            return;
        };
        let Some(label) = self.annotation.target.clone() else {
            return;
        };
        let text = self
            .annotation
            .text
            .text
            .trim()
            .chars()
            .take(4000)
            .collect::<String>();
        if text.is_empty()
            || self.annotation.capturing()
            || self.document().as_ref() != Some(&document)
        {
            return;
        }
        let selector = self.annotation.selector.clone();
        let image = self.annotation.image.take();
        let Some(tab) = self.tab_mut(document.tab) else {
            return;
        };
        tab.notes.push(PageNote {
            label,
            selector,
            text,
            image,
        });
        let number = tab.notes.len();
        self.run_preview(
            &document,
            &json!({"action": "save-note", "number": number}),
            |_| {},
        );
        self.annotation = Annotation::default();
    }

    pub fn take_notes(&mut self) -> Option<(String, Vec<Vec<u8>>)> {
        if !self.owned_tab() {
            return None;
        }
        let document = self.document()?;
        let notes = std::mem::take(&mut self.tab_mut(document.tab)?.notes);
        if notes.is_empty() {
            return None;
        }
        self.run_preview(&document, &json!({"action": "clear-notes"}), |_| {});
        let mut message = format!("Page annotations for {}\n", document.url);
        let mut images = Vec::new();
        for (index, note) in notes.into_iter().enumerate() {
            use std::fmt::Write;
            let _ = write!(message, "\n{}. {}", index + 1, note.label);
            if !note.selector.is_empty() {
                let _ = write!(message, " ({})", note.selector);
            }
            let _ = write!(message, "\n   {}\n", note.text);
            images.extend(note.image);
        }
        Some((message, images))
    }

    pub(super) fn poll_annotation(&mut self, waker: &Waker, tx: &mut Tx) -> bool {
        let Some(document) = self.annotation.document.clone() else {
            return false;
        };
        if self.document().as_ref() != Some(&document) || !self.owned_tab() {
            self.cancel_annotation();
            return true;
        }
        if let Some((_, expires)) = self.annotation.capture {
            let remaining = expires.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                self.annotation.capture = None;
                return true;
            }
            tx.wake_after(remaining);
        }
        if self.annotation.reading || self.annotation.target.is_some() {
            return false;
        }
        let now = Instant::now();
        if let Some(due) = self.annotation.next_read.filter(|due| *due > now) {
            tx.wake_after(due - now);
            return false;
        }
        // Use a paced read while the picker is active. The guest has no IPC entry point.
        let sender = self.sender.clone();
        let wake = waker.clone();
        let ticket = document.clone();
        self.annotation.next_read = Some(now + Duration::from_millis(150));
        self.annotation.reading =
            self.run_preview(&document, &json!({"action": "poll-note"}), move |result| {
                let _ = sender.send(Event::Preview(PreviewResult::Annotation(
                    ticket.clone(),
                    result,
                )));
                wake();
            });
        if !self.annotation.reading {
            tx.wake_after(Duration::from_millis(150));
        }
        false
    }

    pub(super) fn preview_result(&mut self, result: PreviewResult, waker: &Waker, tx: &mut Tx) {
        match result {
            PreviewResult::Annotation(document, value) => {
                if self.annotation.document.as_ref() != Some(&document) {
                    return;
                }
                self.annotation.reading = false;
                if self.document().as_ref() == Some(&document)
                    && let Some(label) = value["label"].as_str()
                    && let Some(selector) = value["selector"].as_str()
                {
                    self.annotation.target = Some(label.chars().take(150).collect());
                    self.annotation.selector = selector.chars().take(800).collect();
                    self.capture_annotation(&value["clip"], waker);
                    tx.focus("browser-note", true);
                }
            }
            PreviewResult::Crop(id, image) => {
                if self
                    .annotation
                    .capture
                    .is_some_and(|(pending, _)| id == pending)
                {
                    self.annotation.capture = None;
                    self.annotation.image = image;
                }
            }
            PreviewResult::Agent {
                document,
                session,
                id,
                mut result,
            } => {
                if self.session.as_deref() != Some(&session)
                    || !self.owned_tab()
                    || self.document().as_ref() != Some(&document)
                    || self.vault.open
                    || self.fill.is_some()
                    || self.annotation.active()
                {
                    result = failure("The preview changed. Read the current page again.");
                } else if let Some(point) = result.get("point") {
                    let sent = self
                        .tab()
                        .and_then(|tab| tab.view.as_ref())
                        .is_some_and(|view| mouse(view, point, result["acted"] == "click"));
                    result = input_result(sent, result["acted"].as_str().unwrap_or("input"));
                } else if let Some(key) = result["pressed"].as_str() {
                    let sent = self
                        .tab()
                        .and_then(|tab| tab.view.as_ref())
                        .is_some_and(|view| press(view, key));
                    result = input_result(sent, "press");
                } else if result.is_null() {
                    result = failure("The preview did not answer. Retry after the page loads.");
                }
                self.answers.push(answer(&id, result));
            }
        }
    }

    fn capture_annotation(&mut self, clip: &Value, waker: &Waker) {
        let Some(view) = self.tab().and_then(|tab| tab.view.as_ref()) else {
            return;
        };
        if !["x", "y", "width", "height"].iter().all(|field| {
            clip[*field]
                .as_f64()
                .is_some_and(|value| (0.0..=1_000_000.0).contains(&value))
        }) || !clip["width"]
            .as_f64()
            .is_some_and(|value| (1.0..=1200.0).contains(&value))
            || !clip["height"]
                .as_f64()
                .is_some_and(|value| (1.0..=900.0).contains(&value))
        {
            return;
        }
        let id = Uuid::new_v4();
        let sender = self.sender.clone();
        let wake = waker.clone();
        let handler =
            CallDevToolsProtocolMethodCompletedHandler::create(Box::new(move |status, raw| {
                let image = status.ok().and_then(|_| {
                    let value: Value = serde_json::from_str(&raw).ok()?;
                    let data = value["data"]
                        .as_str()
                        .filter(|data| data.len() <= 8 * 1024 * 1024)?;
                    STANDARD.decode(data).ok()
                });
                let _ = sender.send(Event::Preview(PreviewResult::Crop(id, image)));
                wake();
                Ok(())
            }));
        let args = json!({"format":"png","captureBeyondViewport":false,"clip":{
            "x":clip["x"],"y":clip["y"],"width":clip["width"],"height":clip["height"],"scale":1
        }});
        if call_devtools(view, "Page.captureScreenshot", args, &handler) {
            self.annotation.capture = Some((id, Instant::now() + Duration::from_secs(2)));
        }
    }

    pub fn agent_preview_event(&mut self, kind: &str, payload: &Value) {
        let target = payload["url"].as_str().unwrap_or_default().trim();
        if kind == "preview.open" {
            let url = web_url(target).or_else(|| Url::from_file_path(file_target(target)?).ok());
            let Some(url) = url else {
                self.error = Some("Hermes sent an unsupported preview address.");
                return;
            };
            if !self.tab().is_some_and(|tab| {
                tab.agent_opened
                    && tab.owner == self.session
                    && tab.pending.as_deref().or(tab.current.as_deref()) == Some(url.as_str())
            }) {
                self.add_tab(Some(url), false);
                if let Some(tab) = self.tab_mut(self.active) {
                    tab.agent_opened = true;
                    if let Some(label) = payload["label"]
                        .as_str()
                        .filter(|label| !label.trim().is_empty())
                    {
                        tab.title = label.chars().take(100).collect();
                    }
                }
            }
        } else {
            let ids: Vec<_> = self
                .tabs
                .iter()
                .filter(|tab| {
                    tab.agent_opened
                        && tab.owner == self.session
                        && (target.is_empty()
                            || tab.pending.as_deref().or(tab.current.as_deref()) == Some(target)
                            || tab
                                .file
                                .as_ref()
                                .is_some_and(|path| file_target(target).as_ref() == Some(path)))
                })
                .map(|tab| tab.id)
                .collect();
            for id in ids {
                self.close_tab(id);
            }
        }
    }

    pub fn agent_preview_request(&mut self, request: &Value, waker: &Waker) -> Option<Value> {
        let id = &request["id"];
        let params = &request["params"];
        let session = params["session_id"].as_str().filter(|id| !id.is_empty());
        if session.is_none() || session != self.session.as_deref() {
            return Some(decline(id));
        }
        if !self.owned_tab() {
            return Some(decline(id));
        }
        let read = request["method"] == "preview.read";
        let action = if read {
            "read"
        } else {
            params["action"].as_str().unwrap_or_default()
        };
        let reply = |result| Some(answer(id, result));
        let tab = self.tab()?;
        if let Some(path) = &tab.file {
            return reply(if read {
                json!({"kind":"file","title":tab.title,"path":path,"url":tab.current,
                    "text":"","start":0,"end":0,"total_chars":0,
                    "note":"The file is visible in Rune. Use read_file for its contents."})
            } else {
                failure("This tab is a local file preview.")
            });
        }
        if self.vault.open || self.fill.is_some() || self.annotation.active() {
            return reply(failure(
                "The user is working in this preview. Try again when they finish.",
            ));
        }
        if matches!(action, "back" | "forward" | "reload") {
            let available = match action {
                "back" => tab.back,
                "forward" => tab.forward,
                _ => tab.view.is_some() && !tab.loading,
            };
            if !available {
                return reply(failure("This navigation is unavailable."));
            }
            if action == "reload" {
                self.reload_or_stop();
            } else {
                self.navigate_history(action == "back");
            }
            return reply(input_result(true, action));
        }
        if !matches!(
            action,
            "read"
                | "elements"
                | "click"
                | "hover"
                | "type"
                | "press"
                | "scroll"
                | "pin"
                | "unpin"
                | "hold"
                | "strobe"
        ) {
            return reply(failure("Rune does not recognize this preview action."));
        }
        let Some(document) = self.document() else {
            return reply(failure("The preview page is still loading."));
        };
        let mut args = json!({"action":action});
        for field in ["ref", "selector", "key", "to", "text"] {
            if let Some(value) = params[field].as_str() {
                let limit = if field == "text" { 20000 } else { 1000 };
                args[field] = Value::String(value.chars().take(limit).collect());
            }
        }
        for field in ["start", "count", "amount", "max"] {
            if let Some(value) = params[field].as_i64() {
                args[field] = json!(value.clamp(-1_000_000, 1_000_000));
            }
        }
        for field in ["submit", "allow_shortcut"] {
            args[field] = json!(params[field] == true);
        }
        let sender = self.sender.clone();
        let wake = waker.clone();
        let ticket = document.clone();
        let request_id = id.clone();
        let session = session.unwrap_or_default().to_owned();
        if self.run_preview(&document, &args, move |result| {
            let _ = sender.send(Event::Preview(PreviewResult::Agent {
                document: ticket.clone(),
                session: session.clone(),
                id: request_id.clone(),
                result,
            }));
            wake();
        }) {
            None
        } else {
            reply(failure("Could not access this preview."))
        }
    }

    fn run_preview(
        &self,
        document: &Document,
        args: &Value,
        done: impl Fn(Value) + Send + 'static,
    ) -> bool {
        let Some(tab) = self
            .tab()
            .filter(|tab| tab.id == document.tab && tab.generation.get() == document.generation)
        else {
            return false;
        };
        let Some(view) = &tab.view else { return false };
        let script = format!(
            "({SCRIPT})({}, {}, {args})",
            json!(tab.script_key),
            json!(document.url)
        );
        view.evaluate_script_with_callback(&script, move |raw| {
            done(serde_json::from_str(&raw).unwrap_or(Value::Null));
        })
        .is_ok()
    }
}

fn failure(message: &str) -> Value {
    json!({"success":false,"error":message})
}

fn input_result(ok: bool, verb: &str) -> Value {
    if ok {
        json!({"success":true,"acted":verb,"note":"Call elements for the current controls."})
    } else {
        failure("Could not send input to the preview.")
    }
}

fn decline(id: &Value) -> Value {
    json!({"jsonrpc":"2.0","id":id,"error":{"code":4404,"message":"This window is not showing the requesting chat's preview."}})
}

fn answer(id: &Value, value: Value) -> Value {
    json!({"jsonrpc":"2.0","id":id,"result":{"value":value.to_string()}})
}

fn input(view: &WebView, method: &str, args: Value) -> bool {
    let handler = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(|_, _| Ok(())));
    call_devtools(view, method, args, &handler)
}

fn call_devtools(
    view: &WebView,
    method: &str,
    args: Value,
    handler: &webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2CallDevToolsProtocolMethodCompletedHandler,
) -> bool {
    let method = CoTaskMemPWSTR::from(method);
    let args = args.to_string();
    let args = CoTaskMemPWSTR::from(args.as_str());
    unsafe {
        view.webview().CallDevToolsProtocolMethod(
            *method.as_ref().as_pcwstr(),
            *args.as_ref().as_pcwstr(),
            handler,
        )
    }
    .is_ok()
}

fn mouse(view: &WebView, point: &Value, click: bool) -> bool {
    let (Some(x), Some(y)) = (point["x"].as_f64(), point["y"].as_f64()) else {
        return false;
    };
    if !(0.0..=16000.0).contains(&x) || !(0.0..=16000.0).contains(&y) {
        return false;
    }
    let move_ok = input(
        view,
        "Input.dispatchMouseEvent",
        json!({"type":"mouseMoved","x":x,"y":y}),
    );
    if !click {
        return move_ok;
    }
    let down = input(
        view,
        "Input.dispatchMouseEvent",
        json!({"type":"mousePressed","x":x,"y":y,"button":"left","buttons":1,"clickCount":1}),
    );
    let up = input(
        view,
        "Input.dispatchMouseEvent",
        json!({"type":"mouseReleased","x":x,"y":y,"button":"left","buttons":0,"clickCount":1}),
    );
    move_ok && down && up
}

fn press(view: &WebView, key: &str) -> bool {
    let code = match key {
        "Enter" => 13,
        "Escape" => 27,
        "Tab" => 9,
        "Backspace" => 8,
        "Delete" => 46,
        "ArrowLeft" => 37,
        "ArrowUp" => 38,
        "ArrowRight" => 39,
        "ArrowDown" => 40,
        "Home" => 36,
        "End" => 35,
        "PageUp" => 33,
        "PageDown" => 34,
        key if key.len() == 1 => u32::from(key.as_bytes()[0].to_ascii_uppercase()),
        _ => return false,
    };
    let text = (key.len() == 1)
        .then_some(key)
        .unwrap_or(if key == "Enter" { "\r" } else { "" });
    let down = input(
        view,
        "Input.dispatchKeyEvent",
        json!({"type":"keyDown","key":key,"text":text,"windowsVirtualKeyCode":code}),
    );
    let up = input(
        view,
        "Input.dispatchKeyEvent",
        json!({"type":"keyUp","key":key,"windowsVirtualKeyCode":code}),
    );
    down && up
}

pub(super) fn source_file(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_none_or(|extension| {
            !matches!(
                extension.to_ascii_lowercase().as_str(),
                "html"
                    | "htm"
                    | "pdf"
                    | "svg"
                    | "png"
                    | "jpg"
                    | "jpeg"
                    | "gif"
                    | "webp"
                    | "ico"
                    | "bmp"
                    | "avif"
                    | "mp3"
                    | "wav"
                    | "mp4"
                    | "webm"
                    | "ogg"
            )
        })
}

pub(super) fn load_source(path: PathBuf, tab: u64, sender: Sender<Event>, wake: Waker) {
    std::thread::spawn(move || {
        let rendered = render_source(&path);
        let _ = sender.send(Event::File(tab, rendered));
        wake();
    });
}

fn render_source(path: &Path) -> Option<String> {
    const LIMIT: u64 = 2 * 1024 * 1024;
    let mut text = String::new();
    std::fs::File::open(path)
        .ok()?
        .take(LIMIT + 1)
        .read_to_string(&mut text)
        .ok()?;
    if text.len() as u64 > LIMIT || text.contains('\0') {
        return None;
    }
    let mut page = String::from(concat!(
        "<!doctype html><meta charset=utf-8>",
        "<meta http-equiv=Content-Security-Policy content=\"default-src 'none';style-src 'unsafe-inline'\">",
        "<style>body{color-scheme:dark;background:#141618;color:#e9efec;font:15px/1.55 system-ui;",
        "margin:1.5rem;overflow-wrap:anywhere}pre{white-space:pre-wrap;background:#212628;padding:1em}",
        "a{color:#76cdb5}table{border-collapse:collapse}td,th{border:1px solid #495252;padding:.3em .5em}</style>"
    ));
    if path
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("md") || ext.eq_ignore_ascii_case("markdown"))
    {
        html::push_html(
            &mut page,
            Parser::new_ext(
                &text,
                Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH,
            )
            .map(|event| match event {
                Markdown::Html(raw) | Markdown::InlineHtml(raw) => Markdown::Text(raw),
                other => other,
            }),
        );
    } else {
        page.push_str("<pre>");
        for character in text.chars() {
            match character {
                '&' => page.push_str("&amp;"),
                '<' => page.push_str("&lt;"),
                '>' => page.push_str("&gt;"),
                value => page.push(value),
            }
        }
        page.push_str("</pre>");
    }
    Some(page)
}
