use super::{
    ComposerDraft, Conversation, Desktop, Link, PastedImage, Request, SendConfirmation, Turn,
    Uploaded, attachments,
};
use crate::gateway::text;
use crate::transcript;
use rune::{ClipboardContent, TextEdit, Tx};
use serde_json::{Value, json};
use session_view::TimelineHost;
use session_view::composer::attachments::{clipboard_image_format, is_rich_text_paste};
use std::path::PathBuf;
use uuid::Uuid;

impl Desktop {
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
            self.queue_attachment(attachments::Input::File(path.clone()));
        }
        tx.focus("composer-input", false);
    }

    pub fn paste_image(&mut self, content: &ClipboardContent, tx: &mut Tx) -> bool {
        if is_rich_text_paste(content) {
            return false;
        }
        if let Some(image) = content.image() {
            self.queue_attachment(attachments::Input::Image(image.png().into(), "png", None));
            return true;
        }
        let Some((format, _, extension)) = clipboard_image_format(content.offered_types()) else {
            return false;
        };
        let read = Uuid::new_v4();
        self.draft.attachment_reads.push(read);
        tx.read_clipboard_format(format, move |desktop: &mut Desktop, bytes, _| {
            if let Some(bytes) = bytes {
                desktop.start_attachment(
                    read,
                    attachments::Input::Image(bytes.into(), extension, None),
                );
            } else {
                desktop.finish_attachment(read, Err("Could not read the image.".into()));
            }
        });
        true
    }

    pub(super) fn restore_draft(&mut self, mut draft: ComposerDraft) {
        if !draft.edit.text.trim().is_empty() && !self.draft.edit.text.trim().is_empty() {
            draft.edit = TextEdit::new(format!("{}\n\n{}", draft.edit.text, self.draft.edit.text));
        } else if draft.edit.text.trim().is_empty() {
            draft.edit = std::mem::take(&mut self.draft.edit);
        }
        draft.images.append(&mut self.draft.images);
        draft.files.append(&mut self.draft.files);
        draft
            .attachment_reads
            .append(&mut self.draft.attachment_reads);
        self.draft = draft;
        self.save_due = Some(self.clock);
        self.save_draft();
    }

    pub fn can_send(&self) -> bool {
        self.draft.has_content()
            && self.draft.attachment_reads.is_empty()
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
        if self.draft.images.len() > attachments::MAX_IMAGES {
            self.error = Some("Remove images until there are at most 10.".into());
            return;
        }
        let draft = std::mem::take(&mut self.draft);
        self.save_due = Some(self.clock);
        self.save_draft();
        self.error = None;
        self.selection.picker = false;
        self.selection.effort_picker = false;
        tx.focus("composer-input", false);
        match &self.conversation {
            Conversation::Draft => {
                let mut params = json!({
                    "source": "gui", "request_id": Uuid::new_v4().to_string(),
                    "client": {"name": "hermes-rune", "version": env!("CARGO_PKG_VERSION"), "kind": "desktop"}
                });
                if let Some(model) = &self.selection.draft {
                    params["model"] = json!(model.id);
                    params["provider"] = json!(model.provider);
                }
                if let Some(effort) = self.selection.draft_effort {
                    params["reasoning"] = json!(effort);
                }
                if let Some(speed) = self.selection.draft_speed {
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
            let params = json!({"session_id": session, "ext": image.extension});
            let bytes = image.attachment.bytes.clone();
            self.rpc_with_image(
                Request::UploadAttachment {
                    session,
                    draft,
                    uploaded,
                },
                "image.attach_bytes",
                params,
                Some(bytes),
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

    pub(super) fn created(&mut self, draft: ComposerDraft, result: &Value, tx: &mut Tx) {
        let session = text(result, "session_id");
        if session.is_empty() {
            self.restore_draft(draft);
            self.error = Some("Hermes returned no chat ID.".into());
            return;
        }
        self.open_snapshot(result, "", true, tx);
        self.selection.picker = false;
        self.selection.catalog = None;
        self.selection.draft = None;
        self.selection.draft_effort = None;
        self.selection.draft_speed = None;
        self.record_new_chat(
            &draft.edit.text,
            result["revision"].as_u64().unwrap_or_default(),
        );
        self.submit(session.into(), draft, Uploaded::default());
        self.refresh_history();
    }

    pub(super) fn prompt_result(
        &mut self,
        draft: ComposerDraft,
        steering_generation: Option<u64>,
        result: &Value,
        tx: &mut Tx,
    ) {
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
                self.error = Some("That turn ended before Hermes received your steer.".into());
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

    pub(super) fn attachment_result(
        &mut self,
        session: String,
        draft: ComposerDraft,
        mut uploaded: Uploaded,
        result: &Value,
    ) {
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
}
