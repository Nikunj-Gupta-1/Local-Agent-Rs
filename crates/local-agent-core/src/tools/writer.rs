use crate::scratchpad::SCRATCHPAD_NAME;
use crate::tools::guard::{guard_path, GuardError};
use crate::types::DiffPreview;
use serde_json::{json, Value};
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};

fn allowed_write_roots(workspace_roots: &[PathBuf], output_dir: &Path) -> Vec<PathBuf> {
    let mut all = workspace_roots.to_vec();
    all.push(output_dir.to_path_buf());
    all
}

/// Resolve a guarded write target (F2: supports workspace-scoped relative paths and subdirectories,
/// as well as output_dir, while forbidding direct writes to `scratchpad.md`).
pub fn resolve_write_target(
    raw_path: &str,
    workspace_roots: &[PathBuf],
    output_dir: &Path,
) -> Result<PathBuf, GuardError> {
    let trimmed = raw_path.trim();
    if trimmed.is_empty() {
        return Err(GuardError::InvalidTraversal("empty path".to_string()));
    }
    let allowed = allowed_write_roots(workspace_roots, output_dir);
    let target = guard_path(trimmed, &allowed)?;
    if target
        .file_name()
        .and_then(|s| s.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case(SCRATCHPAD_NAME))
    {
        return Err(GuardError::InvalidTraversal(
            "Direct writes to scratchpad.md are forbidden; use update_scratchpad instead."
                .to_string(),
        ));
    }
    Ok(target)
}

/// Build a visual diff preview before HITL authorization (F4).
pub fn preview_write_diff(
    raw_path: &str,
    content: &str,
    append: bool,
    workspace_roots: &[PathBuf],
    output_dir: &Path,
) -> Result<DiffPreview, GuardError> {
    let target = resolve_write_target(raw_path, workspace_roots, output_dir)?;
    const MAX_PREVIEW_LINES: usize = 80;

    let added_all: Vec<String> = content.lines().map(String::from).collect();
    let mut truncated = added_all.len() > MAX_PREVIEW_LINES;
    let added_lines: Vec<String> = added_all.into_iter().take(MAX_PREVIEW_LINES).collect();

    if !target.exists() {
        return Ok(DiffPreview {
            path: target.to_string_lossy().to_string(),
            is_new_file: true,
            start_line: 1,
            context_before: Vec::new(),
            removed_lines: Vec::new(),
            added_lines,
            context_after: Vec::new(),
            truncated,
        });
    }

    let existing = std::fs::read_to_string(&target).unwrap_or_default();
    let existing_lines: Vec<String> = existing.lines().map(String::from).collect();

    if append {
        let start = existing_lines.len() + 1;
        let ctx_start = existing_lines.len().saturating_sub(3);
        return Ok(DiffPreview {
            path: target.to_string_lossy().to_string(),
            is_new_file: false,
            start_line: start,
            context_before: existing_lines[ctx_start..].to_vec(),
            removed_lines: Vec::new(),
            added_lines,
            context_after: Vec::new(),
            truncated,
        });
    }

    if existing_lines.len() > MAX_PREVIEW_LINES {
        truncated = true;
    }
    Ok(DiffPreview {
        path: target.to_string_lossy().to_string(),
        is_new_file: false,
        start_line: 1,
        context_before: Vec::new(),
        removed_lines: existing_lines.into_iter().take(MAX_PREVIEW_LINES).collect(),
        added_lines,
        context_after: Vec::new(),
        truncated,
    })
}

pub fn write_file(
    raw_path: &str,
    content: &str,
    append: bool,
    workspace_roots: &[PathBuf],
    output_dir: &Path,
) -> Result<Value, GuardError> {
    let target = resolve_write_target(raw_path, workspace_roots, output_dir)?;
    if let Some(parent) = target.parent()
        && let Err(err) = std::fs::create_dir_all(parent)
    {
        return Ok(json!({"ok": false, "error": err.to_string()}));
    }

    let res = if append {
        OpenOptions::new()
            .create(true)
            .append(true)
            .open(&target)
            .and_then(|mut f| f.write_all(content.as_bytes()))
    } else {
        std::fs::write(&target, content.as_bytes())
    };

    match res {
        Ok(()) => {
            let words_written = content.split_whitespace().count();
            let total_file_words = std::fs::read_to_string(&target)
                .map(|s| s.split_whitespace().count())
                .unwrap_or(words_written);
            Ok(json!({
                "ok": true,
                "path": target.to_string_lossy(),
                "mode": if append { "appended" } else { "created/overwritten" },
                "bytes_written": content.len(),
                "words_written": words_written,
                "total_file_words": total_file_words,
            }))
        }
        Err(err) => Ok(json!({"ok": false, "error": err.to_string()})),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_scoped_write_creates_subdirs_and_blocks_escape() {
        let td = tempfile::tempdir().unwrap();
        let ws = td.path().join("ws");
        let out = td.path().join("out");
        std::fs::create_dir_all(&ws).unwrap();

        let res = write_file("src/calc.py", "def add(a, b):\n    return a + b\n", false, std::slice::from_ref(&ws), &out).unwrap();
        assert_eq!(res["ok"], true);
        assert!(ws.join("src/calc.py").exists());

        let preview = preview_write_diff("src/calc.py", "print('hi')\n", true, std::slice::from_ref(&ws), &out).unwrap();
        assert!(!preview.is_new_file);
        assert_eq!(preview.start_line, 3);
        assert_eq!(preview.added_lines, vec!["print('hi')"]);

        assert!(write_file("../escape.txt", "bad", false, std::slice::from_ref(&ws), &out).is_err());
        assert!(write_file("scratchpad.md", "bad", false, std::slice::from_ref(&ws), &out).is_err());
    }
}
