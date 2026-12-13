use crate::types::{ScratchpadSnapshot, Subtask, SubtaskStatus};
use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};

pub const SCRATCHPAD_NAME: &str = "scratchpad.md";

#[derive(Debug, Clone)]
pub struct ScratchpadManager {
    pub output_dir: PathBuf,
    pub workspace_roots: Vec<PathBuf>,
    pub path: PathBuf,
    pub goal: String,
    pub plan: Vec<Subtask>,
    pub files: BTreeSet<String>,
    pub discoveries: Vec<String>,
    pub notes: Vec<String>,
    pub evidence: Vec<String>,
    pub user_prompts: Vec<String>,
}

impl ScratchpadManager {
    pub fn new(output_dir: PathBuf, workspace_roots: Vec<PathBuf>) -> Self {
        let path = output_dir.join(SCRATCHPAD_NAME);
        Self {
            output_dir,
            workspace_roots,
            path,
            goal: String::new(),
            plan: Vec::new(),
            files: BTreeSet::new(),
            discoveries: Vec::new(),
            notes: Vec::new(),
            evidence: Vec::new(),
            user_prompts: Vec::new(),
        }
    }

    pub fn set_paths(&mut self, output_dir: PathBuf, workspace_roots: Vec<PathBuf>) {
        self.output_dir = output_dir;
        self.path = self.output_dir.join(SCRATCHPAD_NAME);
        if !workspace_roots.is_empty() {
            self.workspace_roots = workspace_roots;
        }
    }

    pub fn clear(&mut self) {
        self.goal.clear();
        self.plan.clear();
        self.files.clear();
        self.discoveries.clear();
        self.notes.clear();
        self.evidence.clear();
        self.user_prompts.clear();
        let _ = std::fs::remove_file(&self.path);
    }

    pub fn add_prompt(&mut self, prompt: &str) {
        let trimmed = prompt.trim();
        if !trimmed.is_empty() && !self.user_prompts.iter().any(|p| p == trimmed) {
            self.user_prompts.push(trimmed.to_string());
            self.write();
        }
    }

    pub fn add_file(&mut self, filepath: &Path) {
        if filepath.file_name().and_then(|s| s.to_str()) == Some(SCRATCHPAD_NAME) {
            return;
        }
        let resolved = std::fs::canonicalize(filepath)
            .map(crate::tools::guard::strip_windows_verbatim)
            .unwrap_or_else(|_| filepath.to_path_buf());
        let mut display = resolved.to_string_lossy().to_string();
        for root in &self.workspace_roots {
            let canon_root = std::fs::canonicalize(root)
                .map(crate::tools::guard::strip_windows_verbatim)
                .unwrap_or_else(|_| root.clone());
            if let Ok(rel) = resolved.strip_prefix(&canon_root) {
                display = rel.to_string_lossy().to_string();
                break;
            }
        }
        if self.files.insert(display) {
            self.write();
        }
    }

    pub fn add_discovery(&mut self, text: &str) {
        let trimmed = text.trim();
        if !trimmed.is_empty() && !self.discoveries.iter().any(|d| d == trimmed) {
            self.discoveries.push(trimmed.to_string());
            self.write();
        }
    }

    pub fn add_note(&mut self, text: &str) {
        let trimmed = text.trim();
        if !trimmed.is_empty() && !self.notes.iter().any(|n| n == trimmed) {
            self.notes.push(trimmed.to_string());
            self.write();
        }
    }

    pub fn add_evidence<I, S>(&mut self, items: I)
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut changed = false;
        for item in items {
            let trimmed = item.as_ref().trim();
            if !trimmed.is_empty() && !self.evidence.iter().any(|e| e == trimmed) {
                self.evidence.push(trimmed.to_string());
                changed = true;
            }
        }
        if changed {
            if self.evidence.len() > 15 {
                let start = self.evidence.len() - 15;
                self.evidence = self.evidence.split_off(start);
            }
            self.write();
        }
    }

    pub fn set_subtask_status(&mut self, subtask_id: usize, status: SubtaskStatus) {
        for st in &mut self.plan {
            if st.id == subtask_id {
                st.status = status;
            }
        }
        self.write();
    }

    pub fn replace_remaining_plan(&mut self, completed_ids: &HashSet<usize>, new_subtasks: &[Subtask]) {
        let mut kept: Vec<Subtask> = self
            .plan
            .iter()
            .filter(|st| completed_ids.contains(&st.id))
            .cloned()
            .collect();
        for st in new_subtasks {
            kept.push(st.clone());
        }
        self.plan = kept;
        self.write();
    }

    pub fn load_or_init(&mut self, goal: &str, subtasks: Option<&[Subtask]>) {
        self.goal = goal.to_string();
        self.plan = subtasks.map(|s| s.to_vec()).unwrap_or_default();
        self.write();
    }

    pub fn build_agent_view(&self, max_chars: usize) -> String {
        let mut lines = vec![
            "## Goal".to_string(),
            truncate_chars(if self.goal.is_empty() { "(none)" } else { &self.goal }, 400),
            String::new(),
            "## User Prompts History (Session)".to_string(),
        ];

        let recent_start = self.user_prompts.len().saturating_sub(4);
        if self.user_prompts.is_empty() {
            lines.push("_(none yet)_".to_string());
        } else {
            for (idx, p) in self.user_prompts[recent_start..].iter().enumerate() {
                lines.push(format!("{}. {}", recent_start + idx + 1, truncate_chars(p, 220)));
            }
        }

        lines.push(String::new());
        lines.push("## Plan Progress".to_string());
        if self.plan.is_empty() {
            lines.push("_(no structured plan — single task mode)_".to_string());
        } else {
            let mut current_shown = false;
            for st in &self.plan {
                match st.status {
                    SubtaskStatus::Done => {
                        lines.push(format!("- [x] **[{}] {}** (Completed)", st.id, st.title));
                    }
                    SubtaskStatus::Failed => {
                        lines.push(format!("- [!] **[{}] {}** (Failed / Blocked)", st.id, st.title));
                    }
                    SubtaskStatus::Running | SubtaskStatus::Pending if !current_shown => {
                        lines.push(format!(
                            "- [/] **[{}] {}** (CURRENT FOCUS — Only implement this!) — {}",
                            st.id, st.title, st.scope
                        ));
                        current_shown = true;
                    }
                    _ => {
                        // Future subtasks intentionally hidden to keep focus narrow
                    }
                }
            }
        }

        lines.push(String::new());
        lines.push("## Files Created/Modified".to_string());
        if self.files.is_empty() {
            lines.push("_(none yet)_".to_string());
        } else {
            for f in self.files.iter().take(25) {
                lines.push(format!("- `{f}`"));
            }
            if self.files.len() > 25 {
                lines.push(format!("- _(... and {} more files)_", self.files.len() - 25));
            }
        }

        lines.push(String::new());
        lines.push("## Key Discoveries".to_string());
        if self.discoveries.is_empty() {
            lines.push("_(none yet)_".to_string());
        } else {
            let start = self.discoveries.len().saturating_sub(6);
            for d in &self.discoveries[start..] {
                lines.push(format!("- {}", truncate_chars(d, 240)));
            }
        }

        lines.push(String::new());
        lines.push("## Verified Tool Evidence".to_string());
        if self.evidence.is_empty() {
            lines.push("_(none yet)_".to_string());
        } else {
            let start = self.evidence.len().saturating_sub(6);
            for e in &self.evidence[start..] {
                lines.push(format!("- {}", truncate_chars(e, 240)));
            }
        }

        lines.push(String::new());
        lines.push("## Notes / Warnings".to_string());
        if self.notes.is_empty() {
            lines.push("_(none yet)_".to_string());
        } else {
            let start = self.notes.len().saturating_sub(5);
            for n in &self.notes[start..] {
                lines.push(format!("- {}", truncate_chars(n, 200)));
            }
        }

        let rendered = lines.join("\n");
        if max_chars > 0 && rendered.chars().count() > max_chars {
            let suffix = "\n... _(scratchpad truncated to fit context budget)_";
            let keep = max_chars.saturating_sub(suffix.chars().count()).max(200);
            format!("{}{suffix}", truncate_chars(&rendered, keep))
        } else {
            rendered
        }
    }

    pub fn render_markdown(&self) -> String {
        let mut lines = vec![
            "# Agent Scratchpad".to_string(),
            String::new(),
            "## Goal".to_string(),
            String::new(),
            if self.goal.is_empty() {
                "(none)".to_string()
            } else {
                self.goal.clone()
            },
            String::new(),
            "## User Prompts History".to_string(),
            String::new(),
        ];

        if self.user_prompts.is_empty() {
            lines.push("_(none yet)_".to_string());
        } else {
            for (idx, p) in self.user_prompts.iter().enumerate() {
                lines.push(format!("{}. {p}", idx + 1));
            }
        }

        lines.extend([String::new(), "## Plan".to_string(), String::new()]);
        if self.plan.is_empty() {
            lines.push("_(no structured plan)_".to_string());
        } else {
            for st in &self.plan {
                let mark = match st.status {
                    SubtaskStatus::Done => "[x]",
                    SubtaskStatus::Running => "[/]",
                    SubtaskStatus::Failed => "[!]",
                    SubtaskStatus::Pending => "[ ]",
                };
                let deps = if st.depends_on.is_empty() {
                    String::new()
                } else {
                    format!(" (depends_on: {:?})", st.depends_on)
                };
                lines.push(format!("- {mark} **[{}] {}**{deps} — {}", st.id, st.title, st.scope));
            }
        }

        lines.extend([String::new(), "## Files Created/Modified".to_string(), String::new()]);
        if self.files.is_empty() {
            lines.push("_(none yet)_".to_string());
        } else {
            for f in &self.files {
                lines.push(format!("- `{f}`"));
            }
        }

        lines.extend([String::new(), "## Key Discoveries".to_string(), String::new()]);
        if self.discoveries.is_empty() {
            lines.push("_(none yet)_".to_string());
        } else {
            for d in &self.discoveries {
                lines.push(format!("- {d}"));
            }
        }

        lines.extend([String::new(), "## Verified Tool Evidence".to_string(), String::new()]);
        if self.evidence.is_empty() {
            lines.push("_(none yet)_".to_string());
        } else {
            let start = self.evidence.len().saturating_sub(8);
            for e in &self.evidence[start..] {
                lines.push(format!("- {e}"));
            }
        }

        lines.extend([String::new(), "## Notes / Warnings".to_string(), String::new()]);
        if self.notes.is_empty() {
            lines.push("_(none yet)_".to_string());
        } else {
            for n in &self.notes {
                lines.push(format!("- {n}"));
            }
        }
        lines.push(String::new());
        lines.join("\n")
    }

    pub fn write(&self) {
        if let Some(parent) = self.path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(&self.path, self.render_markdown());
    }

    pub fn snapshot(&self) -> ScratchpadSnapshot {
        ScratchpadSnapshot {
            goal: self.goal.clone(),
            plan: self.plan.clone(),
            files: self.files.iter().cloned().collect(),
            discoveries: self.discoveries.clone(),
            notes: self.notes.clone(),
            evidence: self.evidence.clone(),
            user_prompts: self.user_prompts.clone(),
        }
    }
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    s.chars().take(max_chars).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scratchpad_persists_full_state_and_bounds_agent_view() {
        let dir = tempfile::tempdir().unwrap();
        let mut sm = ScratchpadManager::new(dir.path().to_path_buf(), vec![dir.path().to_path_buf()]);

        sm.load_or_init(
            "Test Goal",
            Some(&[
                Subtask {
                    id: 1,
                    title: "Subtask 1".into(),
                    scope: "Scope 1".into(),
                    depends_on: vec![],
                    status: SubtaskStatus::Pending,
                },
                Subtask {
                    id: 2,
                    title: "Hidden Future Subtask".into(),
                    scope: "Scope 2".into(),
                    depends_on: vec![1],
                    status: SubtaskStatus::Pending,
                },
            ]),
        );
        sm.add_discovery("Found config file at ./config.toml");
        sm.add_note("Remember to run tests");
        sm.add_file(&dir.path().join("test.txt"));
        sm.add_file(&dir.path().join(SCRATCHPAD_NAME));

        let view = sm.build_agent_view(2400);
        assert!(view.contains("Test Goal"));
        assert!(view.contains("Subtask 1"));
        assert!(!view.contains("Hidden Future Subtask"));
        assert!(view.contains("Found config file"));
        assert!(sm.path.exists());
        assert!(!sm.files.contains(SCRATCHPAD_NAME));

        for i in 0..15 {
            sm.add_discovery(&format!("Discovery #{i}: {}", "detail ".repeat(25)));
        }
        let capped = sm.build_agent_view(600);
        assert!(capped.chars().count() <= 620);
        let disk = std::fs::read_to_string(&sm.path).unwrap();
        assert!(disk.contains("Discovery #0"));
    }
}
