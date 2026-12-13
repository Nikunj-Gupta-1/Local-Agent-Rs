use crate::context::ContextProfile;
use crate::types::{ChatMessage, ContextMode, Role};
use chrono::Local;
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use thiserror::Error;
use uuid::Uuid;

/// Bounded in-memory multi-turn conversation history sliced to fit the active context profile.
#[derive(Debug, Clone)]
pub struct SessionHistory {
    pub max_entries: usize,
    pub max_user_chars: usize,
    pub max_assistant_chars: usize,
    pub messages: Vec<ChatMessage>,
}

impl Default for SessionHistory {
    fn default() -> Self {
        Self {
            max_entries: 24,
            max_user_chars: 3_000,
            max_assistant_chars: 6_000,
            messages: Vec::new(),
        }
    }
}

impl SessionHistory {
    pub fn clear(&mut self) {
        self.messages.clear();
    }

    pub fn record_turn(&mut self, user_prompt: &str, assistant_reply: &str) {
        let u = user_prompt.trim();
        let a = assistant_reply.trim();
        if u.is_empty() {
            return;
        }
        let u_capped: String = u.chars().take(self.max_user_chars).collect();
        self.messages.push(ChatMessage::user(u_capped));
        if !a.is_empty() {
            let a_capped: String = a.chars().take(self.max_assistant_chars).collect();
            self.messages.push(ChatMessage::assistant(a_capped));
        }
        if self.messages.len() > self.max_entries {
            let keep_from = self.messages.len() - self.max_entries;
            self.messages = self.messages.split_off(keep_from);
        }
    }

    pub fn recent_messages(&self, profile: &ContextProfile) -> Vec<ChatMessage> {
        if self.messages.is_empty() {
            return Vec::new();
        }
        let max_chars = match profile.mode {
            ContextMode::Low => 2_400,
            ContextMode::Normal => 8_000,
            ContextMode::High => 16_000,
        };

        let mut selected = Vec::new();
        let mut used = 0usize;
        for msg in self.messages.iter().rev() {
            let mut content = msg.content.clone();
            if used + content.len() > max_chars && !selected.is_empty() {
                break;
            }
            if content.chars().count() > max_chars {
                let keep = max_chars.saturating_sub(40).max(400);
                let cut: String = content.chars().take(keep).collect();
                content = format!("{cut}\n... [earlier reply truncated]");
            }
            used += content.len();
            selected.push(ChatMessage {
                role: msg.role,
                content,
                tool_calls: Vec::new(),
                tool_call_id: None,
                name: None,
            });
        }

        selected.reverse();
        while selected.first().is_some_and(|m| m.role != Role::User) {
            selected.remove(0);
        }
        selected
    }

    pub fn format_summary(&self, profile: &ContextProfile) -> String {
        let msgs = self.recent_messages(profile);
        if msgs.is_empty() {
            return String::new();
        }
        let start = msgs.len().saturating_sub(6);
        msgs[start..]
            .iter()
            .map(|m| {
                let role = if m.role == Role::User { "User" } else { "Assistant" };
                let trimmed = m.content.trim();
                let snippet = if trimmed.chars().count() > 900 {
                    format!("{}...", trimmed.chars().take(900).collect::<String>())
                } else {
                    trimmed.to_string()
                };
                format!("{role}: {snippet}")
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}

#[derive(Debug, Error)]
pub enum SessionStoreError {
    #[error("SQLite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionSummary {
    pub id: String,
    pub title: String,
    pub workspace_root: String,
    pub created_at: String,
    pub updated_at: String,
    pub message_count: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionRecord {
    pub summary: SessionSummary,
    pub history: Vec<ChatMessage>,
    pub timeline_events: Vec<Value>,
}

/// Persistent SQLite multi-session store powering the SwiftUI sidebar switcher (F3).
pub struct SessionStore {
    db_path: PathBuf,
    conn: Mutex<Connection>,
}

impl SessionStore {
    pub fn open(db_path: &Path) -> Result<Self, SessionStoreError> {
        if let Some(parent) = db_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(db_path)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.execute_batch(
            "
            CREATE TABLE IF NOT EXISTS sessions (
                id TEXT PRIMARY KEY,
                title TEXT NOT NULL,
                workspace_root TEXT NOT NULL,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL,
                history_json TEXT NOT NULL DEFAULT '[]',
                timeline_json TEXT NOT NULL DEFAULT '[]'
            );
            CREATE INDEX IF NOT EXISTS idx_sessions_updated ON sessions(updated_at DESC);
            ",
        )?;
        Ok(Self {
            db_path: db_path.to_path_buf(),
            conn: Mutex::new(conn),
        })
    }

    pub fn db_path(&self) -> &Path {
        &self.db_path
    }

    pub fn create_session(
        &self,
        title: Option<&str>,
        workspace_root: &str,
    ) -> Result<SessionSummary, SessionStoreError> {
        let id = format!("sess_{}", &Uuid::new_v4().simple().to_string()[..12]);
        let now = Local::now().to_rfc3339();
        let final_title = title
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("New Session")
            .to_string();

        let conn = self.conn.lock().expect("session db mutex");
        conn.execute(
            "INSERT INTO sessions (id, title, workspace_root, created_at, updated_at, history_json, timeline_json)
             VALUES (?1, ?2, ?3, ?4, ?5, '[]', '[]')",
            params![id, final_title, workspace_root, now, now],
        )?;
        Ok(SessionSummary {
            id,
            title: final_title,
            workspace_root: workspace_root.to_string(),
            created_at: now.clone(),
            updated_at: now,
            message_count: 0,
        })
    }

    pub fn list_sessions(&self, limit: usize) -> Result<Vec<SessionSummary>, SessionStoreError> {
        let conn = self.conn.lock().expect("session db mutex");
        let mut stmt = conn.prepare(
            "SELECT id, title, workspace_root, created_at, updated_at, history_json
             FROM sessions ORDER BY updated_at DESC LIMIT ?1",
        )?;
        let mut out = Vec::new();
        let rows = stmt.query_map(params![limit as i64], |r| {
            let hist_str: String = r.get(5)?;
            let count = serde_json::from_str::<Vec<ChatMessage>>(&hist_str)
                .map(|v| v.len())
                .unwrap_or(0);
            Ok(SessionSummary {
                id: r.get(0)?,
                title: r.get(1)?,
                workspace_root: r.get(2)?,
                created_at: r.get(3)?,
                updated_at: r.get(4)?,
                message_count: count,
            })
        })?;
        for item in rows.flatten() {
            out.push(item);
        }
        Ok(out)
    }

    pub fn get_session(&self, session_id: &str) -> Result<Option<SessionRecord>, SessionStoreError> {
        let conn = self.conn.lock().expect("session db mutex");
        let mut stmt = conn.prepare(
            "SELECT id, title, workspace_root, created_at, updated_at, history_json, timeline_json
             FROM sessions WHERE id = ?1",
        )?;
        let mut rows = stmt.query_map(params![session_id], |r| {
            let hist_str: String = r.get(5)?;
            let tl_str: String = r.get(6)?;
            let history: Vec<ChatMessage> = serde_json::from_str(&hist_str).unwrap_or_default();
            let timeline_events: Vec<Value> = serde_json::from_str(&tl_str).unwrap_or_default();
            let message_count = history.len();
            Ok(SessionRecord {
                summary: SessionSummary {
                    id: r.get(0)?,
                    title: r.get(1)?,
                    workspace_root: r.get(2)?,
                    created_at: r.get(3)?,
                    updated_at: r.get(4)?,
                    message_count,
                },
                history,
                timeline_events,
            })
        })?;
        Ok(rows.next().transpose()?)
    }

    pub fn rename_session(&self, session_id: &str, new_title: &str) -> Result<bool, SessionStoreError> {
        let title = new_title.trim();
        if title.is_empty() {
            return Ok(false);
        }
        let now = Local::now().to_rfc3339();
        let conn = self.conn.lock().expect("session db mutex");
        let updated = conn.execute(
            "UPDATE sessions SET title = ?1, updated_at = ?2 WHERE id = ?3",
            params![title, now, session_id],
        )?;
        Ok(updated > 0)
    }

    pub fn delete_session(&self, session_id: &str) -> Result<bool, SessionStoreError> {
        let conn = self.conn.lock().expect("session db mutex");
        let deleted = conn.execute("DELETE FROM sessions WHERE id = ?1", params![session_id])?;
        Ok(deleted > 0)
    }

    /// Upsert session history & serialized timeline events (auto-titling from first user prompt if untitled).
    pub fn save_session_state(
        &self,
        session_id: &str,
        workspace_root: &str,
        auto_title_hint: Option<&str>,
        history: &[ChatMessage],
        timeline_events: &[Value],
    ) -> Result<(), SessionStoreError> {
        let now = Local::now().to_rfc3339();
        let hist_json = serde_json::to_string(history).unwrap_or_else(|_| "[]".to_string());
        let tl_json = serde_json::to_string(timeline_events).unwrap_or_else(|_| "[]".to_string());

        let conn = self.conn.lock().expect("session db mutex");
        let existing_title: Option<String> = conn
            .query_row(
                "SELECT title FROM sessions WHERE id = ?1",
                params![session_id],
                |r| r.get(0),
            )
            .ok();

        let derived_title = auto_title_hint
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| {
                let first_line = s.lines().next().unwrap_or(s).trim();
                if first_line.chars().count() > 48 {
                    format!("{}…", first_line.chars().take(47).collect::<String>())
                } else {
                    first_line.to_string()
                }
            });

        match existing_title {
            Some(cur) => {
                let next_title = if cur == "New Session"
                    && let Some(t) = derived_title
                {
                    t
                } else {
                    cur
                };
                conn.execute(
                    "UPDATE sessions SET title = ?1, workspace_root = ?2, updated_at = ?3, history_json = ?4, timeline_json = ?5 WHERE id = ?6",
                    params![next_title, workspace_root, now, hist_json, tl_json, session_id],
                )?;
            }
            None => {
                let title = derived_title.unwrap_or_else(|| "New Session".to_string());
                conn.execute(
                    "INSERT INTO sessions (id, title, workspace_root, created_at, updated_at, history_json, timeline_json)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                    params![session_id, title, workspace_root, now, now, hist_json, tl_json],
                )?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_store_crud_and_auto_title() {
        let td = tempfile::tempdir().unwrap();
        let store = SessionStore::open(&td.path().join("sessions.db")).unwrap();

        let created = store.create_session(None, "/ws/proj").unwrap();
        assert_eq!(created.title, "New Session");

        let mut hist = SessionHistory::default();
        hist.record_turn("Build a calculator module with tests", "Created calculator.rs");
        store
            .save_session_state(
                &created.id,
                "/ws/proj",
                Some("Build a calculator module with tests"),
                &hist.messages,
                &[serde_json::json!({"type": "token", "content": "Created calculator.rs"})],
            )
            .unwrap();

        let loaded = store.get_session(&created.id).unwrap().unwrap();
        assert_eq!(loaded.summary.title, "Build a calculator module with tests");
        assert_eq!(loaded.history.len(), 2);
        assert_eq!(loaded.timeline_events.len(), 1);

        assert!(store.rename_session(&created.id, "Calculator Project").unwrap());
        assert_eq!(store.list_sessions(10).unwrap()[0].title, "Calculator Project");
        assert!(store.delete_session(&created.id).unwrap());
        assert!(store.list_sessions(10).unwrap().is_empty());
    }
}
