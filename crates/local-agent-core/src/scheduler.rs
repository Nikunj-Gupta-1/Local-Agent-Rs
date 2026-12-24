use crate::types::{
    AssistantMode, ProviderKind, ScheduleRecord, ScheduleRunRecord, ScheduleTriggerKind,
};
use chrono::{DateTime, Local, Utc};
use cron::Schedule as CronSchedule;
use rusqlite::{params, Connection};
use std::path::Path;
use std::str::FromStr;
use std::sync::Mutex;
use std::time::Duration;
use uuid::Uuid;

/// Normalize standard 5-field cron (`min hour dom mon dow`, e.g. `0 8 * * *`) into the
/// 6-field expression (`sec min hour dom mon dow`) expected by the `cron` crate.
pub fn normalize_cron_expr(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Cron expression cannot be empty".to_string());
    }
    let parts: Vec<&str> = trimmed.split_whitespace().collect();
    let six = match parts.len() {
        5 => format!("0 {}", parts.join(" ")),
        6 | 7 => parts.join(" "),
        _ => {
            return Err(format!(
                "Invalid cron expression '{trimmed}': expected 5 fields (e.g. '0 8 * * *' for daily 8 AM)."
            ));
        }
    };
    CronSchedule::from_str(&six)
        .map_err(|e| format!("Invalid cron expression '{trimmed}': {e}"))?;
    Ok(six)
}

/// Compute the next UTC trigger time in RFC3339 from host local timezone.
pub fn compute_next_run_utc(
    trigger_kind: ScheduleTriggerKind,
    cron_expr: &str,
    run_at_utc: Option<&str>,
    after_utc: DateTime<Utc>,
) -> Result<Option<String>, String> {
    match trigger_kind {
        ScheduleTriggerKind::Once => {
            let Some(ts) = run_at_utc.map(str::trim).filter(|s| !s.is_empty()) else {
                return Err("One-shot schedule requires `run_at_utc` ISO-8601 timestamp".to_string());
            };
            let parsed = DateTime::parse_from_rfc3339(ts)
                .map_err(|e| format!("Invalid run_at timestamp '{ts}': {e}"))?
                .with_timezone(&Utc);
            Ok(Some(parsed.to_rfc3339()))
        }
        ScheduleTriggerKind::Cron => {
            let six = normalize_cron_expr(cron_expr)?;
            let sched = CronSchedule::from_str(&six)
                .map_err(|e| format!("Invalid cron expression '{cron_expr}': {e}"))?;
            let after_local = after_utc.with_timezone(&Local);
            let next_local = sched.after(&after_local).next();
            Ok(next_local.map(|dt| dt.with_timezone(&Utc).to_rfc3339()))
        }
    }
}

#[derive(Debug, Clone)]
pub struct NewScheduleRequest {
    pub name: String,
    pub prompt: String,
    pub trigger_kind: ScheduleTriggerKind,
    pub cron_expr: String,
    pub run_at_utc: Option<String>,
    pub enabled: bool,
    pub workspace_root: String,
    pub provider: Option<ProviderKind>,
    pub model: Option<String>,
    pub assistant_mode: AssistantMode,
    pub web_enabled: bool,
    pub allow_writes: bool,
    pub reuse_session: bool,
}

/// Persistent SQLite schedule & run-log store (shares `sessions.db`).
pub struct ScheduleStore {
    conn: Mutex<Connection>,
}

impl ScheduleStore {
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
            CREATE TABLE IF NOT EXISTS schedules (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                prompt TEXT NOT NULL,
                trigger_kind TEXT NOT NULL DEFAULT 'cron',
                cron_expr TEXT NOT NULL DEFAULT '',
                run_at_utc TEXT,
                enabled INTEGER NOT NULL DEFAULT 1,
                workspace_root TEXT NOT NULL DEFAULT '',
                provider TEXT,
                model TEXT,
                assistant_mode TEXT NOT NULL DEFAULT 'light',
                web_enabled INTEGER NOT NULL DEFAULT 1,
                allow_writes INTEGER NOT NULL DEFAULT 0,
                reuse_session INTEGER NOT NULL DEFAULT 0,
                session_id TEXT,
                last_run_at TEXT,
                next_run_at TEXT,
                last_status TEXT NOT NULL DEFAULT 'idle',
                last_summary TEXT NOT NULL DEFAULT '',
                run_count INTEGER NOT NULL DEFAULT 0,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS schedule_runs (
                id TEXT PRIMARY KEY,
                schedule_id TEXT NOT NULL,
                session_id TEXT NOT NULL,
                started_at TEXT NOT NULL,
                finished_at TEXT,
                status TEXT NOT NULL,
                summary TEXT NOT NULL DEFAULT ''
            );
            CREATE INDEX IF NOT EXISTS idx_schedule_runs_sid ON schedule_runs(schedule_id, started_at DESC);
            "#,
        )?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    fn row_to_schedule(row: &rusqlite::Row<'_>) -> Result<ScheduleRecord, rusqlite::Error> {
        let kind_s: String = row.get(3)?;
        let trigger_kind = if kind_s == "once" {
            ScheduleTriggerKind::Once
        } else {
            ScheduleTriggerKind::Cron
        };
        let prov_s: Option<String> = row.get(8)?;
        let provider = prov_s.as_deref().and_then(ProviderKind::from_str_lossy);
        let mode_s: String = row.get(10)?;
        let assistant_mode = AssistantMode::parse_lossy(&mode_s).unwrap_or(AssistantMode::Light);
        Ok(ScheduleRecord {
            id: row.get(0)?,
            name: row.get(1)?,
            prompt: row.get(2)?,
            trigger_kind,
            cron_expr: row.get(4)?,
            run_at_utc: row.get(5)?,
            enabled: row.get::<_, i64>(6)? != 0,
            workspace_root: row.get(7)?,
            provider,
            model: row.get(9)?,
            assistant_mode,
            web_enabled: row.get::<_, i64>(11)? != 0,
            allow_writes: row.get::<_, i64>(12)? != 0,
            reuse_session: row.get::<_, i64>(13)? != 0,
            session_id: row.get(14)?,
            last_run_at: row.get(15)?,
            next_run_at: row.get(16)?,
            last_status: row.get(17)?,
            last_summary: row.get(18)?,
            run_count: row.get::<_, i64>(19)?.max(0) as u64,
            created_at: row.get(20)?,
            updated_at: row.get(21)?,
        })
    }

    pub fn create(&self, req: NewScheduleRequest) -> Result<ScheduleRecord, String> {
        if req.prompt.trim().is_empty() {
            return Err("Schedule prompt cannot be empty".to_string());
        }
        let now = Utc::now();
        let next_run = if req.enabled {
            compute_next_run_utc(
                req.trigger_kind,
                &req.cron_expr,
                req.run_at_utc.as_deref(),
                now,
            )?
        } else {
            None
        };
        let id = format!("sched_{}", &Uuid::new_v4().simple().to_string()[..10]);
        let name = if req.name.trim().is_empty() {
            req.prompt.trim().chars().take(48).collect::<String>()
        } else {
            req.name.trim().to_string()
        };
        let now_str = now.to_rfc3339();
        let kind_str = match req.trigger_kind {
            ScheduleTriggerKind::Cron => "cron",
            ScheduleTriggerKind::Once => "once",
        };
        let prov_str = req.provider.map(|p| p.as_str().to_string());

        let conn = self.conn.lock().expect("schedule store mutex");
        conn.execute(
            "INSERT INTO schedules (
                id, name, prompt, trigger_kind, cron_expr, run_at_utc, enabled,
                workspace_root, provider, model, assistant_mode, web_enabled, allow_writes,
                reuse_session, session_id, last_run_at, next_run_at, last_status,
                last_summary, run_count, created_at, updated_at
             ) VALUES (
                ?1, ?2, ?3, ?4, ?5, ?6, ?7,
                ?8, ?9, ?10, ?11, ?12, ?13,
                ?14, NULL, NULL, ?15, 'idle',
                '', 0, ?16, ?16
             )",
            params![
                id,
                name,
                req.prompt.trim(),
                kind_str,
                req.cron_expr.trim(),
                req.run_at_utc,
                if req.enabled { 1 } else { 0 },
                req.workspace_root,
                prov_str,
                req.model,
                req.assistant_mode.as_str(),
                if req.web_enabled { 1 } else { 0 },
                if req.allow_writes { 1 } else { 0 },
                if req.reuse_session { 1 } else { 0 },
                next_run,
                now_str,
            ],
        )
        .map_err(|e| e.to_string())?;
        drop(conn);
        self.get(&id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "Schedule disappeared after insert".to_string())
    }

    pub fn get(&self, id: &str) -> Result<Option<ScheduleRecord>, rusqlite::Error> {
        let conn = self.conn.lock().expect("schedule store mutex");
        let mut stmt = conn.prepare(
            "SELECT id, name, prompt, trigger_kind, cron_expr, run_at_utc, enabled,
                    workspace_root, provider, model, assistant_mode, web_enabled, allow_writes,
                    reuse_session, session_id, last_run_at, next_run_at, last_status,
                    last_summary, run_count, created_at, updated_at
             FROM schedules WHERE id = ?1",
        )?;
        let mut rows = stmt.query(params![id])?;
        if let Some(row) = rows.next()? {
            Ok(Some(Self::row_to_schedule(row)?))
        } else {
            Ok(None)
        }
    }

    pub fn list(&self) -> Result<Vec<ScheduleRecord>, rusqlite::Error> {
        let conn = self.conn.lock().expect("schedule store mutex");
        let mut stmt = conn.prepare(
            "SELECT id, name, prompt, trigger_kind, cron_expr, run_at_utc, enabled,
                    workspace_root, provider, model, assistant_mode, web_enabled, allow_writes,
                    reuse_session, session_id, last_run_at, next_run_at, last_status,
                    last_summary, run_count, created_at, updated_at
             FROM schedules ORDER BY created_at DESC",
        )?;
        let rows = stmt.query_map([], Self::row_to_schedule)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn list_due(&self, now_utc: DateTime<Utc>) -> Result<Vec<ScheduleRecord>, rusqlite::Error> {
        let now_str = now_utc.to_rfc3339();
        let all = self.list()?;
        Ok(all
            .into_iter()
            .filter(|s| {
                s.enabled
                    && s.last_status != "running"
                    && s.next_run_at
                        .as_deref()
                        .is_some_and(|next| next <= now_str.as_str())
            })
            .collect())
    }

    pub fn set_enabled(&self, id: &str, enabled: bool) -> Result<Option<ScheduleRecord>, String> {
        let Some(cur) = self.get(id).map_err(|e| e.to_string())? else {
            return Ok(None);
        };
        let next_run = if enabled {
            compute_next_run_utc(
                cur.trigger_kind,
                &cur.cron_expr,
                cur.run_at_utc.as_deref(),
                Utc::now(),
            )?
        } else {
            None
        };
        let now = Utc::now().to_rfc3339();
        let conn = self.conn.lock().expect("schedule store mutex");
        conn.execute(
            "UPDATE schedules SET enabled = ?1, next_run_at = ?2, updated_at = ?3 WHERE id = ?4",
            params![if enabled { 1 } else { 0 }, next_run, now, id],
        )
        .map_err(|e| e.to_string())?;
        drop(conn);
        self.get(id).map_err(|e| e.to_string())
    }

    pub fn set_allow_writes(&self, id: &str, allow_writes: bool) -> Result<Option<ScheduleRecord>, String> {
        let now = Utc::now().to_rfc3339();
        let conn = self.conn.lock().expect("schedule store mutex");
        let n = conn
            .execute(
                "UPDATE schedules SET allow_writes = ?1, updated_at = ?2 WHERE id = ?3",
                params![if allow_writes { 1 } else { 0 }, now, id],
            )
            .map_err(|e| e.to_string())?;
        drop(conn);
        if n == 0 {
            return Ok(None);
        }
        self.get(id).map_err(|e| e.to_string())
    }

    pub fn mark_running(&self, id: &str, session_id: &str) -> Result<String, rusqlite::Error> {
        let run_id = format!("srun_{}", &Uuid::new_v4().simple().to_string()[..10]);
        let now = Utc::now().to_rfc3339();
        let conn = self.conn.lock().expect("schedule store mutex");
        conn.execute(
            "UPDATE schedules SET last_status = 'running', session_id = ?1, updated_at = ?2 WHERE id = ?3",
            params![session_id, now, id],
        )?;
        conn.execute(
            "INSERT INTO schedule_runs (id, schedule_id, session_id, started_at, finished_at, status, summary)
             VALUES (?1, ?2, ?3, ?4, NULL, 'running', '')",
            params![run_id, id, session_id, now],
        )?;
        Ok(run_id)
    }

    pub fn mark_finished(
        &self,
        id: &str,
        run_id: &str,
        session_id: &str,
        status: &str,
        summary: &str,
    ) -> Result<(), rusqlite::Error> {
        let now = Utc::now();
        let now_str = now.to_rfc3339();
        let cur = self.get(id)?;
        let (next_enabled, next_run) = match cur {
            Some(s) if s.trigger_kind == ScheduleTriggerKind::Once => (false, None),
            Some(s) if s.enabled => (
                true,
                compute_next_run_utc(s.trigger_kind, &s.cron_expr, s.run_at_utc.as_deref(), now)
                    .ok()
                    .flatten(),
            ),
            _ => (false, None),
        };
        let clipped: String = summary.trim().chars().take(600).collect();
        let conn = self.conn.lock().expect("schedule store mutex");
        conn.execute(
            "UPDATE schedules
             SET enabled = ?1, next_run_at = ?2, last_run_at = ?3, last_status = ?4,
                 last_summary = ?5, session_id = ?6, run_count = run_count + 1, updated_at = ?3
             WHERE id = ?7",
            params![
                if next_enabled { 1 } else { 0 },
                next_run,
                now_str,
                status,
                clipped,
                session_id,
                id
            ],
        )?;
        conn.execute(
            "UPDATE schedule_runs SET finished_at = ?1, status = ?2, summary = ?3 WHERE id = ?4",
            params![now_str, status, clipped, run_id],
        )?;
        Ok(())
    }

    pub fn list_runs(&self, schedule_id: &str, limit: usize) -> Result<Vec<ScheduleRunRecord>, rusqlite::Error> {
        let conn = self.conn.lock().expect("schedule store mutex");
        let mut stmt = conn.prepare(
            "SELECT id, schedule_id, session_id, started_at, finished_at, status, summary
             FROM schedule_runs WHERE schedule_id = ?1 ORDER BY started_at DESC LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![schedule_id, limit.clamp(1, 50) as i64], |r| {
            Ok(ScheduleRunRecord {
                id: r.get(0)?,
                schedule_id: r.get(1)?,
                session_id: r.get(2)?,
                started_at: r.get(3)?,
                finished_at: r.get(4)?,
                status: r.get(5)?,
                summary: r.get(6)?,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn delete(&self, id: &str) -> Result<bool, rusqlite::Error> {
        let conn = self.conn.lock().expect("schedule store mutex");
        let _ = conn.execute("DELETE FROM schedule_runs WHERE schedule_id = ?1", params![id]);
        let n = conn.execute("DELETE FROM schedules WHERE id = ?1", params![id])?;
        Ok(n > 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cron_parsing_one_shot_and_lifecycle() {
        let td = tempfile::tempdir().unwrap();
        let store = ScheduleStore::open(td.path().join("sessions.db")).unwrap();

        assert!(normalize_cron_expr("0 8 * * *").is_ok());
        assert!(normalize_cron_expr("not a cron").is_err());

        let created = store
            .create(NewScheduleRequest {
                name: "Morning News".into(),
                prompt: "Summarize top Rust news".into(),
                trigger_kind: ScheduleTriggerKind::Cron,
                cron_expr: "*/15 * * * *".into(),
                run_at_utc: None,
                enabled: true,
                workspace_root: td.path().to_string_lossy().into_owned(),
                provider: None,
                model: None,
                assistant_mode: AssistantMode::Light,
                web_enabled: true,
                allow_writes: false,
                reuse_session: false,
            })
            .unwrap();
        assert!(created.next_run_at.is_some());
        assert!(!created.allow_writes);

        // One-shot due immediately
        let past = (Utc::now() - chrono::Duration::seconds(5)).to_rfc3339();
        let once = store
            .create(NewScheduleRequest {
                name: "Ping Once".into(),
                prompt: "Check status".into(),
                trigger_kind: ScheduleTriggerKind::Once,
                cron_expr: String::new(),
                run_at_utc: Some(past),
                enabled: true,
                workspace_root: td.path().to_string_lossy().into_owned(),
                provider: None,
                model: None,
                assistant_mode: AssistantMode::Light,
                web_enabled: false,
                allow_writes: false,
                reuse_session: false,
            })
            .unwrap();
        let due = store.list_due(Utc::now()).unwrap();
        assert!(due.iter().any(|s| s.id == once.id));

        let run_id = store.mark_running(&once.id, "sess_once").unwrap();
        store
            .mark_finished(&once.id, &run_id, "sess_once", "ok", "All good")
            .unwrap();
        let after = store.get(&once.id).unwrap().unwrap();
        assert!(!after.enabled); // one-shot auto-disables
        assert_eq!(after.run_count, 1);
        assert_eq!(store.list_runs(&once.id, 5).unwrap().len(), 1);
    }
}
