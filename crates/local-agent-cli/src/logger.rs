use chrono::Local;
use local_agent_core::types::AgentEvent;
use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Write};
use std::path::Path;

/// Appends structured JSONL session events under `<log_dir>/session_<id>.jsonl`.
pub struct SessionLogger {
    writer: Option<BufWriter<File>>,
}

impl SessionLogger {
    pub fn open(log_dir: &Path, session_id: &str) -> Self {
        let _ = std::fs::create_dir_all(log_dir);
        let safe_id: String = session_id
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let stamp = Local::now().format("%Y%m%d").to_string();
        let path = log_dir.join(format!("session_{stamp}_{safe_id}.jsonl"));
        let writer = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .ok()
            .map(BufWriter::new);
        Self { writer }
    }

    pub fn log_event(&mut self, event: &AgentEvent) {
        let Some(ref mut w) = self.writer else {
            return;
        };
        if let Ok(line) = serde_json::to_string(event) {
            let _ = writeln!(w, "{line}");
            let _ = w.flush();
        }
    }
}
