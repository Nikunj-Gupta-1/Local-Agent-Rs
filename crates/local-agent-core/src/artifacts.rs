use crate::types::{ArtifactComment, ArtifactRecord};
use chrono::Utc;
use rusqlite::{params, Connection};
use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;
use uuid::Uuid;

/// SQLite-backed store for commentable Markdown Artifacts (shares `sessions.db`).
pub struct ArtifactStore {
    conn: Mutex<Connection>,
}

impl ArtifactStore {
    pub fn open(db_path: impl AsRef<Path>) -> Result<Self, rusqlite::Error> {
        let p = db_path.as_ref();
        if let Some(parent) = p.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let conn = Connection::open(p)?;
        conn.busy_timeout(Duration::from_secs(5))?;
        conn.execute_batch(
            r#"
            PRAGMA journal_mode = WAL;
            CREATE TABLE IF NOT EXISTS artifacts (
                id TEXT PRIMARY KEY,
                session_id TEXT NOT NULL,
                title TEXT NOT NULL,
                kind TEXT NOT NULL DEFAULT 'document',
                content TEXT NOT NULL,
                version INTEGER NOT NULL DEFAULT 1,
                status TEXT NOT NULL DEFAULT 'draft',
                comments_json TEXT NOT NULL DEFAULT '[]',
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_artifacts_session ON artifacts(session_id, updated_at DESC);
            "#,
        )?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    fn row_to_record(row: &rusqlite::Row<'_>) -> Result<ArtifactRecord, rusqlite::Error> {
        let comments_str: String = row.get(7)?;
        let comments: Vec<ArtifactComment> =
            serde_json::from_str(&comments_str).unwrap_or_default();
        Ok(ArtifactRecord {
            id: row.get(0)?,
            session_id: row.get(1)?,
            title: row.get(2)?,
            kind: row.get(3)?,
            content: row.get(4)?,
            version: row.get::<_, i64>(5)?.max(1) as usize,
            status: row.get(6)?,
            comments,
            created_at: row.get(8)?,
            updated_at: row.get(9)?,
        })
    }

    pub fn create(
        &self,
        session_id: &str,
        title: &str,
        kind: &str,
        content: &str,
    ) -> Result<ArtifactRecord, rusqlite::Error> {
        let now = Utc::now().to_rfc3339();
        let id = format!("art_{}", &Uuid::new_v4().simple().to_string()[..10]);
        let clean_title = if title.trim().is_empty() {
            "Untitled Artifact"
        } else {
            title.trim()
        };
        let clean_kind = if kind.trim().is_empty() {
            "document"
        } else {
            kind.trim()
        };
        let conn = self.conn.lock().expect("artifact store mutex");
        conn.execute(
            "INSERT INTO artifacts (id, session_id, title, kind, content, version, status, comments_json, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, 1, 'draft', '[]', ?6, ?6)",
            params![id, session_id, clean_title, clean_kind, content, now],
        )?;
        Ok(ArtifactRecord {
            id,
            session_id: session_id.to_string(),
            title: clean_title.to_string(),
            kind: clean_kind.to_string(),
            content: content.to_string(),
            version: 1,
            status: "draft".to_string(),
            comments: Vec::new(),
            created_at: now.clone(),
            updated_at: now,
        })
    }

    pub fn update(
        &self,
        artifact_id: &str,
        title: Option<&str>,
        content: Option<&str>,
        status: Option<&str>,
    ) -> Result<Option<ArtifactRecord>, rusqlite::Error> {
        let Some(mut cur) = self.get(artifact_id)? else {
            return Ok(None);
        };
        if let Some(t) = title.map(str::trim).filter(|s| !s.is_empty()) {
            cur.title = t.to_string();
        }
        if let Some(c) = content
            && c != cur.content
        {
            cur.content = c.to_string();
            cur.version += 1;
        }
        if let Some(s) = status.map(str::trim).filter(|s| !s.is_empty()) {
            cur.status = s.to_string();
        }
        cur.updated_at = Utc::now().to_rfc3339();
        let conn = self.conn.lock().expect("artifact store mutex");
        conn.execute(
            "UPDATE artifacts SET title = ?1, content = ?2, version = ?3, status = ?4, updated_at = ?5 WHERE id = ?6",
            params![cur.title, cur.content, cur.version as i64, cur.status, cur.updated_at, cur.id],
        )?;
        Ok(Some(cur))
    }

    pub fn add_comments(
        &self,
        artifact_id: &str,
        new_comments: &[(String, String)],
        new_status: Option<&str>,
    ) -> Result<Option<ArtifactRecord>, rusqlite::Error> {
        let Some(mut cur) = self.get(artifact_id)? else {
            return Ok(None);
        };
        let now = Utc::now().to_rfc3339();
        for (quote, comment) in new_comments {
            let trimmed = comment.trim();
            if trimmed.is_empty() {
                continue;
            }
            cur.comments.push(ArtifactComment {
                id: format!("cmt_{}", &Uuid::new_v4().simple().to_string()[..8]),
                quote: quote.trim().chars().take(400).collect(),
                comment: trimmed.to_string(),
                created_at: now.clone(),
                resolved: false,
            });
        }
        if let Some(st) = new_status {
            cur.status = st.to_string();
        }
        cur.updated_at = now;
        let comments_json = serde_json::to_string(&cur.comments).unwrap_or_else(|_| "[]".into());
        let conn = self.conn.lock().expect("artifact store mutex");
        conn.execute(
            "UPDATE artifacts SET comments_json = ?1, status = ?2, updated_at = ?3 WHERE id = ?4",
            params![comments_json, cur.status, cur.updated_at, cur.id],
        )?;
        Ok(Some(cur))
    }

    pub fn get(&self, artifact_id: &str) -> Result<Option<ArtifactRecord>, rusqlite::Error> {
        let conn = self.conn.lock().expect("artifact store mutex");
        let mut stmt = conn.prepare(
            "SELECT id, session_id, title, kind, content, version, status, comments_json, created_at, updated_at
             FROM artifacts WHERE id = ?1",
        )?;
        let mut rows = stmt.query(params![artifact_id])?;
        if let Some(row) = rows.next()? {
            Ok(Some(Self::row_to_record(row)?))
        } else {
            Ok(None)
        }
    }

    pub fn list_for_session(&self, session_id: &str) -> Result<Vec<ArtifactRecord>, rusqlite::Error> {
        let conn = self.conn.lock().expect("artifact store mutex");
        let mut stmt = conn.prepare(
            "SELECT id, session_id, title, kind, content, version, status, comments_json, created_at, updated_at
             FROM artifacts WHERE session_id = ?1 ORDER BY updated_at DESC",
        )?;
        let rows = stmt.query_map(params![session_id], Self::row_to_record)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn delete_for_session(&self, session_id: &str) -> Result<(), rusqlite::Error> {
        let conn = self.conn.lock().expect("artifact store mutex");
        conn.execute("DELETE FROM artifacts WHERE session_id = ?1", params![session_id])?;
        Ok(())
    }

    pub fn delete(&self, artifact_id: &str) -> Result<bool, rusqlite::Error> {
        let conn = self.conn.lock().expect("artifact store mutex");
        let n = conn.execute("DELETE FROM artifacts WHERE id = ?1", params![artifact_id])?;
        Ok(n > 0)
    }
}

/// Format inline review comments into a structured user prompt for the agent.
pub fn format_artifact_review_prompt(
    artifact: &ArtifactRecord,
    comments: &[(String, String)],
    approved: bool,
    general_note: Option<&str>,
) -> String {
    if approved && comments.is_empty() {
        let extra = general_note
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|n| format!("\nAdditional note: {n}"))
            .unwrap_or_default();
        return format!(
            "I reviewed and APPROVED artifact `{}` (id: `{}`, v{}). Please proceed.{extra}",
            artifact.title, artifact.id, artifact.version
        );
    }
    let mut out = format!(
        "Review comments on artifact `{}` (id: `{}`, v{}):\n",
        artifact.title, artifact.id, artifact.version
    );
    for (i, (quote, comment)) in comments.iter().enumerate() {
        if quote.trim().is_empty() {
            out.push_str(&format!("\n{}. Comment: {}\n", i + 1, comment.trim()));
        } else {
            out.push_str(&format!(
                "\n{}. On passage:\n> {}\nComment: {}\n",
                i + 1,
                quote.trim().replace('\n', "\n> "),
                comment.trim()
            ));
        }
    }
    if let Some(note) = general_note.map(str::trim).filter(|s| !s.is_empty()) {
        out.push_str(&format!("\nOverall note: {note}\n"));
    }
    out.push_str(&format!(
        "\nPlease address every comment above and update artifact `{}` via `manage_artifact(action=\"update\", artifact_id=\"{}\", ...)`.",
        artifact.title, artifact.id
    ));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn artifact_crud_versioning_and_review_comments() {
        let td = tempfile::tempdir().unwrap();
        let store = ArtifactStore::open(td.path().join("sessions.db")).unwrap();

        let created = store
            .create("sess_1", "Chapter 1 Plan", "plan", "# Scene 1\nRain falls.")
            .unwrap();
        assert_eq!(created.version, 1);

        let updated = store
            .update(&created.id, None, Some("# Scene 1\nHeavy rain falls."), None)
            .unwrap()
            .unwrap();
        assert_eq!(updated.version, 2);

        let commented = store
            .add_comments(
                &created.id,
                &[("Heavy rain falls.".into(), "Make it neon-lit rain".into())],
                Some("changes_requested"),
            )
            .unwrap()
            .unwrap();
        assert_eq!(commented.comments.len(), 1);
        assert_eq!(commented.status, "changes_requested");

        let prompt = format_artifact_review_prompt(
            &commented,
            &[("Heavy rain falls.".into(), "Make it neon-lit rain".into())],
            false,
            None,
        );
        assert!(prompt.contains("Make it neon-lit rain"));
        assert!(prompt.contains(&commented.id));
    }
}
