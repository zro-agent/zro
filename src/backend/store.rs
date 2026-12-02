use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::Serialize;
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Mutex, MutexGuard};

/// A recorded tool call sits in the transcript as its own row, so reloads keep it.
pub const TOOL_ROLE: &str = "tool";
/// What a tool call returned: the row right after the call's own row.
pub const RESULT_ROLE: &str = "result";

#[derive(Debug, Clone, Serialize)]
pub struct ChatMessage {
    pub id: String,
    pub role: String,
    pub content: String,
}

/// One row of `sessions`.
#[derive(Default)]
pub struct StoredSession {
    pub id: String,
    pub title: String,
    pub model: String,
    /// Id of the provider the chat last used; empty means the default.
    pub provider: String,
    pub workspace: Option<String>,
    /// Instructions for this chat only, replacing the agent's.
    pub instructions: Option<String>,
    /// The tool allow/deny list for this chat, as JSON.
    pub tools: Option<String>,
    /// A chat made by a module on someone's behalf, left out of the normal chat list.
    pub hidden: bool,
    /// The chat that started this one.
    pub parent: Option<String>,
}

/// The `sessions` columns, in the order `from_row` reads them.
const SESSION_COLUMNS: &str = "id, title, model, provider, workspace, instructions, tools, hidden, parent";

fn session_from_row(row: &Row) -> rusqlite::Result<StoredSession> {
    Ok(StoredSession {
        id: row.get(0)?,
        title: row.get(1)?,
        model: row.get(2)?,
        provider: row.get(3)?,
        workspace: row.get(4)?,
        instructions: row.get(5)?,
        tools: row.get(6)?,
        hidden: row.get(7)?,
        parent: row.get(8)?,
    })
}

pub struct Store {
    connection: Mutex<Connection>,
}

impl Store {
    /// Opens (creating on first run) the database and imports any JSON sessions left over.
    pub fn open(dir: &Path) -> Result<Self> {
        std::fs::create_dir_all(dir)?;
        let connection = Connection::open(dir.join("data.db"))?;
        connection.execute_batch(
            "PRAGMA journal_mode = WAL;
             CREATE TABLE IF NOT EXISTS sessions (
                 id TEXT PRIMARY KEY,
                 title TEXT NOT NULL,
                 model TEXT NOT NULL,
                 workspace TEXT,
                 provider TEXT NOT NULL DEFAULT '',
                 instructions TEXT,
                 tools TEXT,
                 hidden INTEGER NOT NULL DEFAULT 0,
                 parent TEXT,
                 created_at INTEGER NOT NULL DEFAULT (unixepoch())
             );
             CREATE TABLE IF NOT EXISTS messages (
                 id TEXT PRIMARY KEY,
                 session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
                 role TEXT NOT NULL,
                 content TEXT NOT NULL,
                 created_at INTEGER NOT NULL DEFAULT (unixepoch())
             );
             CREATE INDEX IF NOT EXISTS messages_by_session ON messages(session_id, created_at);
             CREATE TABLE IF NOT EXISTS settings (
                 key TEXT PRIMARY KEY,
                 value TEXT NOT NULL
             );",
        )?;
        Ok(Self {
            connection: Mutex::new(connection),
        })
    }

    fn lock(&self) -> MutexGuard<'_, Connection> {
        // A panic in another request must not take the database with it.
        self.connection.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn list_sessions(&self) -> Result<Vec<StoredSession>> {
        let connection = self.lock();
        let mut statement = connection
            .prepare(&format!("SELECT {SESSION_COLUMNS} FROM sessions ORDER BY lower(title), created_at"))?;
        let rows = statement.query_map([], session_from_row)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn get_session(&self, id: &str) -> Result<Option<StoredSession>> {
        let connection = self.lock();
        let found = connection
            .query_row(&format!("SELECT {SESSION_COLUMNS} FROM sessions WHERE id = ?1"), params![id], session_from_row)
            .optional()?;
        Ok(found)
    }

    /// Messages each chat shows (everything except the recorded tool calls and their results), by chat id.
    pub fn message_counts(&self) -> Result<HashMap<String, usize>> {
        let connection = self.lock();
        let mut statement = connection
            .prepare("SELECT session_id, COUNT(*) FROM messages WHERE role NOT IN (?1, ?2) GROUP BY session_id")?;
        let rows = statement.query_map(params![TOOL_ROLE, RESULT_ROLE], |row| Ok((row.get(0)?, row.get::<_, i64>(1)? as usize)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn session_exists(&self, id: &str) -> Result<bool> {
        let connection = self.lock();
        let count: i64 = connection.query_row(
            "SELECT COUNT(*) FROM sessions WHERE id = ?1",
            params![id],
            |row| row.get(0),
        )?;
        Ok(count > 0)
    }

    pub fn insert_session(&self, session: &StoredSession) -> Result<()> {
        self.lock().execute(
            &format!("INSERT INTO sessions ({SESSION_COLUMNS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)"),
            params![
                session.id, session.title, session.model, session.provider, session.workspace,
                session.instructions, session.tools, session.hidden, session.parent
            ],
        )?;
        Ok(())
    }

    pub fn update_session(&self, session: &StoredSession) -> Result<()> {
        self.lock().execute(
            "UPDATE sessions SET title = ?2, model = ?3, provider = ?4, workspace = ?5,
             instructions = ?6, tools = ?7, hidden = ?8, parent = ?9 WHERE id = ?1",
            params![
                session.id, session.title, session.model, session.provider, session.workspace,
                session.instructions, session.tools, session.hidden, session.parent
            ],
        )?;
        Ok(())
    }

    pub fn delete_session(&self, id: &str) -> Result<()> {
        let connection = self.lock();
        connection.execute("DELETE FROM messages WHERE session_id = ?1", params![id])?;
        connection.execute("DELETE FROM sessions WHERE id = ?1", params![id])?;
        Ok(())
    }

    /// The whole transcript of a session, oldest first.
    pub fn messages(&self, session_id: &str) -> Result<Vec<ChatMessage>> {
        let connection = self.lock();
        let mut statement = connection.prepare(
            "SELECT id, role, content FROM messages WHERE session_id = ?1
             ORDER BY created_at, rowid",
        )?;
        let rows = statement.query_map(params![session_id], |row: &Row| {
            Ok(ChatMessage {
                id: row.get(0)?,
                role: row.get(1)?,
                content: row.get(2)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Replaces a session's whole transcript with these (role, content) rows, in one transaction.
    pub fn replace_messages(&self, session_id: &str, rows: &[(&str, &str)]) -> Result<()> {
        let mut connection = self.lock();
        let transaction = connection.transaction()?;
        transaction.execute("DELETE FROM messages WHERE session_id = ?1", params![session_id])?;
        for (role, content) in rows {
            transaction.execute(
                "INSERT INTO messages (id, session_id, role, content) VALUES (?1, ?2, ?3, ?4)",
                params![uuid::Uuid::new_v4().to_string(), session_id, role, content],
            )?;
        }
        transaction.commit()?;
        Ok(())
    }

    /// Appends one turn as a single transaction, so a half-saved turn never appears.
    /// `calls` are the tool calls behind the reply, as (name, arguments, result).
    pub fn append_turn(
        &self,
        session_id: &str,
        user: &str,
        reply: &str,
        calls: &[(String, String, String)],
    ) -> Result<()> {
        let mut connection = self.lock();
        let transaction = connection.transaction()?;
        transaction.execute(
            "INSERT INTO messages (id, session_id, role, content) VALUES (?1, ?2, ?3, ?4)",
            params![uuid::Uuid::new_v4().to_string(), session_id, "user", user],
        )?;
        // Calls are stored before the answer: the page shows them as its header.
        for (name, args, result) in calls {
            let mut rows = vec![(TOOL_ROLE, format!("{name} {args}"))];
            if !result.is_empty() {
                rows.push((RESULT_ROLE, result.clone()));
            }
            for (role, content) in rows {
                transaction.execute(
                    "INSERT INTO messages (id, session_id, role, content) VALUES (?1, ?2, ?3, ?4)",
                    params![uuid::Uuid::new_v4().to_string(), session_id, role, content],
                )?;
            }
        }
        transaction.execute(
            "INSERT INTO messages (id, session_id, role, content) VALUES (?1, ?2, ?3, ?4)",
            params![uuid::Uuid::new_v4().to_string(), session_id, "assistant", reply],
        )?;
        transaction.commit()?;
        Ok(())
    }

    /// Small values such as the provider settings, as JSON under a key.
    pub fn setting(&self, key: &str) -> Result<Option<serde_json::Value>> {
        let connection = self.lock();
        let stored: Option<String> = connection
            .query_row(
                "SELECT value FROM settings WHERE key = ?1",
                params![key],
                |row| row.get(0),
            )
            .optional()?;
        Ok(stored.and_then(|value| serde_json::from_str(&value).ok()))
    }

    pub fn put_setting(&self, key: &str, value: &serde_json::Value) -> Result<()> {
        self.lock().execute(
            "INSERT INTO settings (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value.to_string()],
        )?;
        Ok(())
    }

}

#[cfg(test)]
mod tests {
    use super::{Store, StoredSession};

    #[test]
    fn turns_are_appended_in_order_and_deleted_with_the_session() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let session = super::StoredSession {
            id: "s1".into(),
            title: "Chat".into(),
            model: "m".into(),
            ..StoredSession::default()
        };
        store.insert_session(&session).unwrap();
        store.append_turn("s1", "one", "1", &[]).unwrap();
        store.append_turn("s1", "two", "2", &[]).unwrap();

        let messages = store.messages("s1").unwrap();
        assert_eq!(
            messages
                .iter()
                .map(|m| m.content.as_str())
                .collect::<Vec<_>>(),
            ["one", "1", "two", "2"]
        );

        store
            .update_session(&super::StoredSession {
                title: "Renamed".into(),
                ..session
            })
            .unwrap();
        assert_eq!(store.list_sessions().unwrap()[0].title, "Renamed");

        store.delete_session("s1").unwrap();
        assert!(store.list_sessions().unwrap().is_empty());
        assert!(store.messages("s1").unwrap().is_empty());
    }

    #[test]
    fn settings_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        assert!(store.setting("config").unwrap().is_none());

        store
            .put_setting("config", &serde_json::json!({"model": "first"}))
            .unwrap();
        store
            .put_setting("config", &serde_json::json!({"model": "second"}))
            .unwrap();
        assert_eq!(store.setting("config").unwrap().unwrap()["model"], "second");
    }

    #[test]
    fn a_chats_own_settings_round_trip_through_the_store() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        store.insert_session(&StoredSession { id: "parent".into(), title: "P".into(), ..StoredSession::default() }).unwrap();
        let child = StoredSession {
            id: "child".into(),
            title: "C".into(),
            instructions: Some("be brief".into()),
            tools: Some(r#"{"deny":["bash"]}"#.into()),
            hidden: true,
            parent: Some("parent".into()),
            ..StoredSession::default()
        };
        store.insert_session(&child).unwrap();
        let loaded = store.get_session("child").unwrap().unwrap();
        assert_eq!(loaded.instructions.as_deref(), Some("be brief"));
        assert_eq!(loaded.tools.as_deref(), Some(r#"{"deny":["bash"]}"#));
        assert!(loaded.hidden);
        assert_eq!(loaded.parent.as_deref(), Some("parent"));
        assert!(!store.get_session("parent").unwrap().unwrap().hidden);
    }
}
