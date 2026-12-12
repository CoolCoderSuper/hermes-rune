use super::{Desktop, PastedImage};
use crate::transcript;
use crate::transcript::MAX_IMAGE_BYTES;
use opencode_kit::model::Attachment;
use rune::Waker;
use std::io::Read;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};
use uuid::Uuid;

pub(super) const MAX_IMAGES: usize = 10;

pub(super) enum Input {
    File(PathBuf),
    Image(Arc<[u8]>, &'static str, Option<String>),
}

pub(super) enum Prepared {
    Document(PathBuf),
    Image(PastedImage),
}

type Outcome = Result<Prepared, String>;

impl Input {
    fn prepare(self) -> Outcome {
        let (bytes, extension, name) = match self {
            Self::File(path) => {
                if !path.is_file() {
                    return Err(format!("Cannot attach {}", path.display()));
                }
                let Some(mime) = path
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .and_then(transcript::image_mime)
                else {
                    return Ok(Prepared::Document(path));
                };
                let mut bytes = Vec::new();
                std::fs::File::open(&path)
                    .and_then(|file| {
                        file.take(MAX_IMAGE_BYTES as u64 + 1)
                            .read_to_end(&mut bytes)
                    })
                    .map_err(|e| e.to_string())?;
                (
                    bytes.into(),
                    mime.trim_start_matches("image/"),
                    path.file_name().map(|n| n.to_string_lossy().into_owned()),
                )
            }
            Self::Image(bytes, ext, name) => (bytes, ext, name),
        };
        if bytes.len() > MAX_IMAGE_BYTES {
            return Err("Images must be 25 MB or smaller.".into());
        }
        let mime = transcript::image_mime(extension).ok_or("Could not read the image.")?;
        image::load_from_memory(&bytes).map_err(|_| "Could not read the image.")?;
        Ok(Prepared::Image(PastedImage {
            extension,
            attachment: Attachment {
                name: name.unwrap_or_default(),
                mime: mime.into(),
                bytes,
                media: None,
            },
        }))
    }
}

pub(super) struct Worker {
    jobs: Sender<(Uuid, Input)>,
    results: Receiver<(Uuid, Outcome)>,
}

impl Worker {
    pub(super) fn start(wake: Waker) -> Self {
        let (jobs, queue) = mpsc::channel::<(Uuid, Input)>();
        let (sender, results) = mpsc::channel();
        std::thread::spawn(move || {
            for (id, input) in queue {
                if sender.send((id, input.prepare())).is_err() {
                    break;
                }
                wake();
            }
        });
        Self { jobs, results }
    }
}

impl Desktop {
    pub(super) fn queue_attachment(&mut self, input: Input) {
        let id = Uuid::new_v4();
        self.draft.attachment_reads.push(id);
        self.start_attachment(id, input);
    }

    pub(super) fn start_attachment(&mut self, id: Uuid, input: Input) {
        if !self
            .attachments
            .as_ref()
            .is_some_and(|worker| worker.jobs.send((id, input)).is_ok())
        {
            self.finish_attachment(id, Err("Attachment worker unavailable.".into()));
        }
    }

    pub(super) fn poll_attachments(&mut self) -> bool {
        let mut changed = false;
        while let Some((id, result)) = self
            .attachments
            .as_ref()
            .and_then(|worker| worker.results.try_recv().ok())
        {
            self.finish_attachment(id, result);
            changed = true;
        }
        changed
    }

    pub(super) fn finish_attachment(&mut self, id: Uuid, result: Outcome) {
        let Some(draft) = std::iter::once(&mut self.draft)
            .chain(self.saved_drafts.values_mut())
            .find(|draft| draft.attachment_reads.contains(&id))
        else {
            return;
        };
        draft.attachment_reads.retain(|read| *read != id);
        match result {
            Ok(Prepared::Document(path)) => {
                if !draft.files.contains(&path) {
                    draft.files.push(path);
                }
            }
            Ok(Prepared::Image(mut image)) => {
                if draft.images.len() >= MAX_IMAGES {
                    self.error = Some(format!(
                        "Hermes supports up to {MAX_IMAGES} images per message."
                    ));
                    return;
                }
                if image.attachment.name.is_empty() {
                    image.attachment.name = format!(
                        "Pasted image {}.{}",
                        draft.images.len() + 1,
                        image.extension
                    );
                }
                draft.images.push(image);
            }
            Err(error) => self.error = Some(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::Conversation;

    #[test]
    fn mixed_attachments_follow_the_original_draft() {
        let mut app = Desktop::new();
        assert!(Input::File("assets".into()).prepare().is_err());
        assert!(
            Input::Image(Arc::from([0u8; 4]), "png", None)
                .prepare()
                .is_err()
        );
        for path in ["README.md", "README.md", "assets/hermes-rune.png"] {
            let id = Uuid::new_v4();
            app.draft.attachment_reads.push(id);
            let result = Input::File(path.into()).prepare();
            app.switch_draft("other");
            app.conversation = Conversation::Opening("other".into());
            app.finish_attachment(id, result);
            assert!(!app.draft.has_content());
            app.switch_draft("");
            app.conversation = Conversation::Draft;
        }
        assert_eq!(app.draft.files.len(), 1);
        assert_eq!(app.draft.images[0].attachment.name, "hermes-rune.png");
        assert!(app.draft.attachment_reads.is_empty());
    }
}
