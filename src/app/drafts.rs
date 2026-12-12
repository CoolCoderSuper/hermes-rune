use super::{ComposerDraft, Desktop};
use rune::{TextEdit, Tx};
use rusqlite::{Connection, OptionalExtension};
use session_view::TimelineHost;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Default)]
pub(super) struct DraftStore {
    profile: Option<PathBuf>,
    db: Option<Connection>,
    ids: HashSet<String>,
    // Keep failed writes tied to the original profile and chat, including deletions.
    dirty: HashMap<(Option<PathBuf>, String), String>,
    pub(super) retry_at: Option<f64>,
    pub(super) warning: Option<String>,
}

fn connect(home: &Path) -> rusqlite::Result<Connection> {
    let db = Connection::open(home.join("rune-drafts.db"))?;
    db.busy_timeout(Duration::from_millis(50))?;
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS drafts (chat TEXT PRIMARY KEY, body TEXT NOT NULL)",
    )?;
    Ok(db)
}

impl DraftStore {
    fn open(&mut self, profile: Option<&Path>, now: f64) {
        self.profile = profile.map(Path::to_owned);
        self.db = None;
        self.ids.clear();
        if self.profile.is_some() {
            let pending = std::mem::take(&mut self.dirty);
            for ((home, id), body) in pending {
                self.dirty
                    .insert((home.or_else(|| self.profile.clone()), id), body);
            }
        }
        self.flush(now);
    }

    fn contains(&self, id: &str) -> bool {
        if self.dirty.is_empty() {
            return self.ids.contains(id);
        }
        self.dirty
            .get(&(self.profile.clone(), id.into()))
            .map_or_else(|| self.ids.contains(id), |body| !body.trim().is_empty())
    }

    fn load(&mut self, id: &str, now: f64) -> String {
        if let Some(body) = self.dirty.get(&(self.profile.clone(), id.into())) {
            return body.clone();
        }
        let Some(db) = &self.db else {
            return String::new();
        };
        db.query_row("SELECT body FROM drafts WHERE chat = ?", [id], |row| {
            row.get(0)
        })
        .optional()
        .unwrap_or_else(|error| {
            self.warning = Some(format!("Could not load the saved draft. {error}"));
            self.retry_at = Some(now + 2.0);
            None
        })
        .unwrap_or_default()
    }

    fn write(&mut self, id: String, body: String, now: f64) {
        self.dirty.insert((self.profile.clone(), id), body);
        self.flush(now);
    }

    pub(super) fn flush(&mut self, now: f64) {
        match self.try_flush() {
            Ok(()) => {
                self.warning = (!self.dirty.is_empty())
                    .then(|| "Drafts are in memory until Hermes supplies a profile.".into());
                self.retry_at = None;
            }
            Err(error) => {
                self.warning = Some(format!(
                    "Draft storage unavailable. Retrying in 2 seconds. {error}"
                ));
                self.retry_at = Some(now + 2.0);
            }
        }
    }

    fn try_flush(&mut self) -> rusqlite::Result<()> {
        if self.db.is_none()
            && let Some(home) = &self.profile
        {
            let db = connect(home)?;
            self.ids = db
                .prepare("SELECT chat FROM drafts WHERE length(trim(body)) > 0")?
                .query_map([], |row| row.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            self.db = Some(db);
        }
        let mut failure = None;
        self.dirty.retain(|(home, id), body| {
            let Some(home) = home else { return true };
            let active = Some(home) == self.profile.as_ref();
            let save = || -> rusqlite::Result<()> {
                let other;
                let db = if active {
                    self.db.as_ref().unwrap()
                } else {
                    other = connect(home)?;
                    &other
                };
                if body.is_empty() {
                    db.execute("DELETE FROM drafts WHERE chat = ?", [id])?;
                } else {
                    db.execute(
                        "INSERT OR REPLACE INTO drafts(chat,body) VALUES (?,?)",
                        [id, body],
                    )?;
                }
                Ok(())
            };
            if let Err(error) = save() {
                failure = Some(error);
                return true;
            }
            if active {
                if body.trim().is_empty() {
                    self.ids.remove(id);
                } else {
                    self.ids.insert(id.clone());
                }
            }
            false
        });
        failure.map_or(Ok(()), Err)
    }
}

impl Desktop {
    pub(super) fn set_profile(&mut self, profile: Option<PathBuf>) {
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
        self.drafts.open(self.profile_home.as_deref(), self.clock);
        if self.save_due.is_none() && self.draft.edit.text.is_empty() {
            let id = self.active_session_id().unwrap_or_default().to_owned();
            self.draft.edit = self.load_text(&id);
        }
    }

    pub(super) fn retry_drafts(&mut self) {
        self.drafts.flush(self.clock);
        if self.drafts.retry_at.is_none()
            && self.save_due.is_none()
            && self.draft.edit.text.is_empty()
        {
            let id = self.active_session_id().unwrap_or_default().to_owned();
            self.draft.edit = self.load_text(&id);
        }
    }

    pub fn has_draft(&self, id: &str) -> bool {
        if self.active_session_id().unwrap_or_default() == id {
            self.draft.has_content()
        } else if let Some(draft) = self.saved_drafts.get(id) {
            draft.has_content()
        } else {
            self.drafts.contains(id)
        }
    }

    pub(super) fn load_text(&mut self, id: &str) -> TextEdit {
        TextEdit::new(self.drafts.load(id, self.clock))
    }

    pub fn draft_warning(&self) -> Option<&str> {
        self.drafts.warning.as_deref()
    }

    pub fn draft_changed(&mut self, tx: &mut Tx) {
        self.save_due = Some(self.clock + 0.4);
        tx.wake_after(Duration::from_millis(400));
    }

    pub(super) fn save_draft(&mut self) {
        if self.save_due.take().is_none() {
            return;
        }
        let id = self.active_session_id().unwrap_or_default().to_owned();
        self.drafts
            .write(id, self.draft.edit.text.to_string(), self.clock);
    }

    pub(super) fn switch_draft(&mut self, target: &str) {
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
            || !previous.attachment_reads.is_empty()
        {
            self.saved_drafts.insert(current, previous);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    #[test]
    fn locked_writes_retry_in_the_original_chat_and_profile() {
        let root = std::env::temp_dir().join(Uuid::new_v4().to_string());
        let other = root.join("other");
        std::fs::create_dir_all(&other).unwrap();
        {
            let mut store = DraftStore::default();
            store.open(Some(&root), 0.);
            store.write("old".into(), "erase".into(), 0.);
            let lock = connect(&root).unwrap();
            lock.execute_batch("BEGIN IMMEDIATE").unwrap();
            store.write("old".into(), String::new(), 1.);
            store.write("a".into(), "draft".into(), 1.);
            assert!(store.retry_at.is_some());
            assert!(store.warning.is_some());
            assert_eq!(store.load("a", 0.), "draft");
            assert_eq!(store.load("old", 0.), "");
            store.open(Some(&other), 2.);
            assert_eq!(store.load("a", 0.), "");
            lock.execute_batch("ROLLBACK").unwrap();
            store.flush(5.);
            assert!(store.warning.is_none());
            assert_eq!(store.load("a", 0.), "");
            store.open(Some(&root), 6.);
            assert_eq!(store.load("a", 0.), "draft");
            assert_eq!(store.load("old", 0.), "");
        }
        for dir in [&other, &root] {
            std::fs::remove_file(dir.join("rune-drafts.db")).unwrap();
            std::fs::remove_dir(dir).unwrap();
        }
    }
}
