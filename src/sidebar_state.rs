use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde_json::{Value, json};

use crate::chat_source::ChatSource;

pub const PAGE_SIZE: usize = 40;

pub fn startup_profile() -> Option<PathBuf> {
    // Custom launchers can choose a profile independently. Wait for their handshake.
    if std::env::var_os("HERMES_BIN").is_some() {
        return None;
    }
    let mut directory = std::ffi::OsString::from(if cfg!(windows) { "hermes" } else { ".hermes" });
    directory.push(std::env::var_os("HERMES_DATA_DIR_SUFFIX").unwrap_or_default());
    let mut root = match std::env::var_os("HERMES_HOME").filter(|value| !value.is_empty()) {
        Some(path) => PathBuf::from(path),
        None if cfg!(windows) => PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join(directory),
        None => std::env::home_dir()?.join(directory),
    };
    if !root.is_absolute() {
        return None;
    }
    let explicit = std::env::var("HERMES_PROFILE")
        .ok()
        .filter(|name| !name.is_empty());
    if root
        .parent()
        .and_then(Path::file_name)
        .is_some_and(|name| name == "profiles")
    {
        if explicit.is_none() {
            return root.canonicalize().ok();
        }
        root = root.parent()?.parent()?.to_owned();
    }
    let profile = explicit.or_else(|| std::fs::read_to_string(root.join("active_profile")).ok());
    if let Some(name) = profile
        .as_deref()
        .map(|name| name.trim_start_matches('\u{feff}').trim())
        && !name.is_empty()
        && name != "default"
    {
        if !name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_".contains(&byte))
        {
            return None;
        }
        root = root.join("profiles").join(name);
    }
    root.canonicalize().ok()
}

const VISIBLE_CHATS: &str = "NOT s.hidden AND NOT s.archived
           AND s.source NOT IN ('cron', 'kanban', 'tool', 'oneshot', 'api_server', 'subagent')
           AND (s.pinned OR s.message_count > 0)
           AND (COALESCE(s.end_reason, '') != 'compression' OR NOT EXISTS (
               SELECT 1 FROM sessions child
               WHERE child.parent_session_id = s.id AND NOT child.hidden AND NOT child.archived
                 AND child.source NOT IN ('subagent', 'tool')
                 AND CASE WHEN json_valid(child.model_config) THEN
                     json_extract(child.model_config, '$._branched_from') IS NULL
                     AND json_extract(child.model_config, '$._reset_from') IS NULL
                     AND json_extract(child.model_config, '$._delegate_from') IS NULL
                     ELSE 1 END
           ))";

const UNREAD: &str = "s.last_read_at IS NOT NULL AND
    (s.last_read_at = 0 OR COALESCE(s.last_activity_at, s.started_at) > s.last_read_at
     OR EXISTS (SELECT 1 FROM messages WHERE session_id = s.id AND timestamp > s.last_read_at))";

pub fn unread_count(connection: &Connection) -> Option<usize> {
    connection
        .prepare_cached(&format!(
            "SELECT COUNT(*) FROM sessions s
         WHERE {UNREAD} AND {VISIBLE_CHATS}"
        ))
        .ok()?
        .query_row([], |row| row.get(0))
        .ok()
}

pub fn history_page(
    connection: &Connection,
    query: &str,
    offset: usize,
    unread_only: bool,
) -> Option<Value> {
    // Keep a compression continuation and its labels together. Forks and resets have
    // their own rows, even when their parent also has a continuation.
    let created = created_source_column(connection);
    let filter = if unread_only { UNREAD } else { "1" };
    let mut query_rows = connection.prepare_cached(&format!(
        "SELECT s.id, COALESCE(s.title, ''), s.source, s.started_at, s.message_count,
                s.pinned, s.last_read_at, s.runtime_revision,
                MAX(COALESCE(s.last_activity_at, s.started_at),
                    COALESCE((SELECT MAX(timestamp) FROM messages WHERE session_id = s.id), s.started_at)) AS activity,
                {created}
         FROM sessions s
         WHERE {VISIBLE_CHATS} AND {filter}
           AND (?1 = '' OR instr(lower(COALESCE(s.title, '')), lower(?1)) > 0
                OR instr(lower(s.id), lower(?1)) > 0)
         ORDER BY s.pinned DESC, activity DESC, s.started_at DESC, s.id DESC
         LIMIT ?2 OFFSET ?3"
    )).ok()?;
    let mut rows = query_rows
        .query_map(params![query, PAGE_SIZE + 1, offset], |row| {
            let activity: f64 = row.get(8)?;
            let watermark: Option<f64> = row.get(6)?;
            Ok(json!({
                "id": row.get::<_, String>(0)?, "title": row.get::<_, String>(1)?,
                "source": row.get::<_, String>(2)?, "created_source": row.get::<_, Option<String>>(9)?,
                "started_at": row.get::<_, f64>(3)?,
                "message_count": row.get::<_, Option<i64>>(4)?, "pinned": row.get::<_, bool>(5)?,
                "unread": watermark.is_some_and(|read| read == 0.0 || activity > read),
                "revision": row.get::<_, u64>(7)?, "last_active_at": activity,
            }))
        })
        .ok()?
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    let next = (rows.len() > PAGE_SIZE).then(|| format!("local:{}", offset + PAGE_SIZE));
    rows.truncate(PAGE_SIZE);
    Some(json!({"sessions": rows, "next_cursor": next}))
}

fn created_source_column(connection: &Connection) -> &'static str {
    if connection
        .prepare_cached("SELECT created_source FROM sessions LIMIT 0")
        .is_ok()
    {
        "created_source"
    } else {
        "NULL"
    }
}

pub fn chat_source(connection: &Connection, id: &str) -> Option<ChatSource> {
    let created = created_source_column(connection);
    connection
        .prepare_cached(&format!(
            "SELECT source, {created} FROM sessions WHERE id = ?"
        ))
        .ok()?
        .query_row([id], |row| {
            let source: Option<String> = row.get(0)?;
            let created: Option<String> = row.get(1)?;
            Ok(ChatSource::from_metadata(
                source.as_deref(),
                created.as_deref(),
            ))
        })
        .ok()?
}

pub fn preview(connection: &Connection, session: &str) -> Option<Value> {
    let mut query = connection
        .prepare_cached(
            "SELECT role, substr(content, 1, 20000), display_kind, timestamp FROM messages
         WHERE session_id = ? AND active AND NOT _compressed_summary
           AND role IN ('user', 'assistant')
           AND COALESCE(display_kind, '') NOT IN ('hidden', 'internal')
         ORDER BY timestamp DESC, id DESC LIMIT 20",
        )
        .ok()?;
    let mut rows = query
        .query_map([session], |row| {
            let content = row.get::<_, Option<String>>(1)?.unwrap_or_default();
            let content = if content.starts_with('[') {
                serde_json::from_str(&content).unwrap_or(Value::String(content))
            } else {
                Value::String(content)
            };
            Ok(json!({"role": row.get::<_, String>(0)?, "content": content,
            "display_kind": row.get::<_, Option<String>>(2)?, "timestamp": row.get::<_, f64>(3)?}))
        })
        .ok()?
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    if rows.is_empty() {
        return None;
    }
    rows.reverse();
    Some(json!({"messages": rows}))
}

pub struct Flags {
    pub pinned: bool,
    pub watermark: Option<f64>,
    pub activity: f64,
    pub revision: u64,
}

impl Flags {
    pub fn unread_at(&self, listed_activity: f64) -> bool {
        self.watermark
            .is_some_and(|read| read == 0.0 || self.activity.max(listed_activity) > read)
    }
}

// The gateway's picker omits read watermarks and revisions. Read those from
// the same local profile Desktop uses. All writes still go through the gateway.
pub fn open(profile: Option<&Path>) -> Option<Connection> {
    let path = profile?.join("state.db");
    let connection = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    connection.busy_timeout(Duration::ZERO).ok()?;
    Some(connection)
}

pub fn flags(connection: &Connection, session: &str) -> Option<Flags> {
    connection
        .prepare_cached(
            "SELECT pinned, last_read_at, MAX(COALESCE(last_activity_at, started_at), \
             COALESCE((SELECT MAX(timestamp) FROM messages WHERE session_id = sessions.id), started_at)), \
             runtime_revision FROM sessions WHERE id = ?",
        )
        .ok()?
        .query_row([session], |row| {
            let watermark: Option<f64> = row.get(1)?;
            let activity: f64 = row.get(2)?;
            Ok(Flags {
                pinned: row.get(0)?,
                watermark,
                activity,
                revision: row.get(3)?,
            })
        })
        .optional()
        .ok()
        .flatten()
}

pub fn pinned_ids(connection: &Connection) -> Option<Vec<String>> {
    let mut query = connection
        .prepare(
            "SELECT id FROM sessions WHERE pinned = 1 AND NOT archived AND NOT hidden \
             AND COALESCE(end_reason, '') != 'compression'",
        )
        .ok()?;
    query
        .query_map([], |row| row.get(0))
        .ok()?
        .collect::<Result<_, _>>()
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unread_count_includes_older_pages_and_respects_visibility() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch("
            CREATE TABLE sessions(id TEXT, title TEXT, source TEXT DEFAULT 'gui',
                started_at REAL DEFAULT 1, message_count INTEGER DEFAULT 1,
                pinned INTEGER DEFAULT 0, last_read_at REAL, runtime_revision INTEGER DEFAULT 0,
                last_activity_at REAL DEFAULT 2, hidden INTEGER DEFAULT 0,
                archived INTEGER DEFAULT 0, end_reason TEXT, parent_session_id INTEGER, model_config TEXT);
            CREATE TABLE messages(session_id INTEGER, timestamp REAL);
            WITH RECURSIVE n(x) AS (VALUES(1) UNION ALL SELECT x+1 FROM n WHERE x < 50)
                INSERT INTO sessions(id, last_read_at) SELECT x, 3 FROM n;
            UPDATE sessions SET last_read_at = 0 WHERE id IN (1,2,3);
            UPDATE sessions SET hidden = 1 WHERE id = 2;
            UPDATE sessions SET archived = 1 WHERE id = 3;
            INSERT INTO messages VALUES(4, 5);
        ").unwrap();
        assert_eq!(unread_count(&db), Some(2));
        let unread = history_page(&db, "", 0, true).unwrap();
        let rows = unread["sessions"].as_array().unwrap();
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().all(|row| row["unread"] == true));
        assert!(rows.iter().any(|row| row["id"] == "1"));
        let page = history_page(&db, "", 0, false).unwrap();
        assert_eq!(page["sessions"].as_array().unwrap().len(), PAGE_SIZE);
        assert!(
            !page["sessions"]
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row["id"] == "1")
        );
    }
}
