use crate::scratchpad::SCRATCHPAD_NAME;
use crate::tools::guard::{guard_path, GuardError};
use crate::types::DiffPreview;
use chrono::Local;
use serde_json::{json, Value};
use std::path::PathBuf;

/// Generate a crisp before/after diff with 3 context lines for HITL approval cards (F4).
pub fn preview_edit_diff(
    path: &str,
    start_line: usize,
    end_line: usize,
    new_text: &str,
    roots: &[PathBuf],
) -> Result<Option<DiffPreview>, GuardError> {
    let p = guard_path(path, roots)?;
    if !p.is_file() || start_line < 1 || end_line < start_line {
        return Ok(None);
    }
    let Ok(original_text) = std::fs::read_to_string(&p) else {
        return Ok(None);
    };
    let lines: Vec<String> = original_text.lines().map(String::from).collect();
    if start_line > lines.len() {
        return Ok(None);
    }
    let clamped_end = end_line.min(lines.len());
    let ctx_before_start = (start_line - 1).saturating_sub(3);
    let ctx_after_end = (clamped_end + 3).min(lines.len());

    const MAX_LINES: usize = 80;
    let removed_all = &lines[(start_line - 1)..clamped_end];
    let added_all: Vec<String> = new_text.lines().map(String::from).collect();
    let truncated = removed_all.len() > MAX_LINES || added_all.len() > MAX_LINES;

    Ok(Some(DiffPreview {
        path: p.to_string_lossy().to_string(),
        is_new_file: false,
        start_line,
        context_before: lines[ctx_before_start..(start_line - 1)].to_vec(),
        removed_lines: removed_all.iter().take(MAX_LINES).cloned().collect(),
        added_lines: added_all.into_iter().take(MAX_LINES).collect(),
        context_after: lines[clamped_end..ctx_after_end].to_vec(),
        truncated,
    }))
}

/// Replace an inclusive 1-indexed line range with backup & rollback on write failure.
pub fn edit_file_lines(
    path: &str,
    start_line: usize,
    end_line: usize,
    new_text: &str,
    roots: &[PathBuf],
    create_backup: bool,
) -> Result<Value, GuardError> {
    let p = guard_path(path, roots)?;
    if p.file_name()
        .and_then(|s| s.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case(SCRATCHPAD_NAME))
    {
        return Err(GuardError::InvalidTraversal(
            "Direct edits to scratchpad.md are forbidden; use update_scratchpad instead."
                .to_string(),
        ));
    }
    if !p.exists() {
        return Ok(json!({"ok": false, "error": format!("File does not exist: {path}")}));
    }
    if !p.is_file() {
        return Ok(json!({"ok": false, "error": format!("Not a file: {path}")}));
    }
    if start_line < 1 || end_line < start_line {
        return Ok(json!({"ok": false, "error": format!("Invalid line range: {start_line}-{end_line}")}));
    }

    let original_text = match std::fs::read_to_string(&p) {
        Ok(t) => t,
        Err(err) if err.kind() == std::io::ErrorKind::InvalidData => {
            return Ok(json!({"ok": false, "error": "File is not valid UTF-8 text"}));
        }
        Err(err) => return Ok(json!({"ok": false, "error": err.to_string()})),
    };

    let lines: Vec<&str> = original_text.split_inclusive('\n').collect();
    let total_lines = lines.len();
    if start_line > total_lines {
        return Ok(json!({
            "ok": false,
            "error": format!("start_line {start_line} is beyond end of file ({total_lines} lines)"),
        }));
    }

    let clamped_end = end_line.min(total_lines);
    let mut replacement: Vec<String> = new_text.split_inclusive('\n').map(String::from).collect();
    if !new_text.is_empty() && !new_text.ends_with('\n') {
        if let Some(last) = replacement.last_mut() {
            last.push('\n');
        } else {
            replacement.push("\n".to_string());
        }
    }

    let original_segment: String = lines[(start_line - 1)..clamped_end].concat();
    let mut updated = String::with_capacity(original_text.len() + new_text.len());
    for ln in &lines[..(start_line - 1)] {
        updated.push_str(ln);
    }
    for ln in &replacement {
        updated.push_str(ln);
    }
    for ln in &lines[clamped_end..] {
        updated.push_str(ln);
    }
    let new_line_count = (start_line - 1) + replacement.len() + (total_lines - clamped_end);

    let mut backup_path: Option<PathBuf> = None;
    if create_backup {
        let ts = Local::now().format("%Y%m%d_%H%M%S");
        let bak_name = format!(
            "{}.{ts}.bak",
            p.file_name().and_then(|s| s.to_str()).unwrap_or("file")
        );
        let bak = p.with_file_name(bak_name);
        if let Err(err) = std::fs::copy(&p, &bak) {
            return Ok(json!({"ok": false, "error": format!("Backup failed: {err}")}));
        }
        backup_path = Some(bak);
    }

    if let Err(err) = std::fs::write(&p, updated.as_bytes()) {
        if let Some(ref bak) = backup_path {
            let _ = std::fs::copy(bak, &p);
        }
        return Ok(json!({
            "ok": false,
            "error": err.to_string(),
            "backup_path": backup_path.map(|b| b.to_string_lossy().to_string()),
        }));
    }

    let orig_excerpt: String = original_segment.chars().take(500).collect();
    let new_excerpt: String = new_text.chars().take(500).collect();

    Ok(json!({
        "ok": true,
        "path": p.to_string_lossy(),
        "backup_path": backup_path.map(|b| b.to_string_lossy().to_string()),
        "start_line": start_line,
        "end_line": clamped_end,
        "original_line_count": total_lines,
        "new_line_count": new_line_count,
        "original_excerpt": orig_excerpt,
        "new_excerpt": new_excerpt,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edit_replaces_lines_generates_diff_and_guards_outside() {
        let td = tempfile::tempdir().unwrap();
        let allowed = td.path().join("allowed");
        let outside = td.path().join("allowed_other");
        std::fs::create_dir_all(&allowed).unwrap();
        std::fs::create_dir_all(&outside).unwrap();

        let f_in = allowed.join("sample.txt");
        let f_out = outside.join("secret.txt");
        std::fs::write(&f_in, "line1\nline2\nline3\nline4\n").unwrap();
        std::fs::write(&f_out, "secret\n").unwrap();

        let roots = vec![allowed.clone()];
        let diff = preview_edit_diff(&f_in.to_string_lossy(), 2, 3, "updated2\nupdated3", &roots)
            .unwrap()
            .unwrap();
        assert_eq!(diff.context_before, vec!["line1"]);
        assert_eq!(diff.removed_lines, vec!["line2", "line3"]);
        assert_eq!(diff.added_lines, vec!["updated2", "updated3"]);
        assert_eq!(diff.context_after, vec!["line4"]);

        let res = edit_file_lines(&f_in.to_string_lossy(), 2, 3, "updated2\nupdated3", &roots, true).unwrap();
        assert_eq!(res["ok"], true);
        assert_eq!(
            std::fs::read_to_string(&f_in).unwrap(),
            "line1\nupdated2\nupdated3\nline4\n"
        );
        assert!(res["backup_path"].as_str().is_some());

        assert!(edit_file_lines(&f_out.to_string_lossy(), 1, 1, "hacked", &roots, false).is_err());
    }
}
