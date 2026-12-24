use crate::scratchpad::SCRATCHPAD_NAME;
use crate::tools::guard::{guard_path, GuardError};
use crate::types::DiffPreview;
use chrono::Local;
use serde_json::{json, Value};
use std::path::PathBuf;

/// One atomic replacement inside a batch `edit_file` call.
#[derive(Debug, Clone)]
pub struct BatchEdit {
    pub target: String,
    pub replacement: String,
    pub replace_all: bool,
}

struct PlannedSpan {
    start: usize,
    end: usize,
    replacement: String,
    edit_index: usize,
}

fn plan_batch_edits(orig: &str, edits: &[BatchEdit]) -> Result<(Vec<PlannedSpan>, Vec<usize>), Vec<String>> {
    let mut errors = Vec::new();
    let mut spans: Vec<PlannedSpan> = Vec::new();

    for (idx, edit) in edits.iter().enumerate() {
        if edit.target.is_empty() {
            errors.push(format!("edit[{idx}]: target cannot be empty"));
            continue;
        }
        let norm_target = edit.target.replace("\r\n", "\n");
        let norm_repl = edit.replacement.replace("\r\n", "\n");
        let matches: Vec<usize> = orig.match_indices(&norm_target).map(|(o, _)| o).collect();
        if matches.is_empty() {
            errors.push(format!("edit[{idx}]: target text not found in file"));
            continue;
        }
        if !edit.replace_all && matches.len() > 1 {
            let lines: Vec<usize> = matches
                .iter()
                .map(|&off| orig[..off].bytes().filter(|&b| b == b'\n').count() + 1)
                .collect();
            errors.push(format!(
                "edit[{idx}]: target matched {} times (at lines {:?}); add surrounding context or set replace_all=true",
                matches.len(),
                lines
            ));
            continue;
        }
        let target_len = norm_target.len();
        for off in matches {
            spans.push(PlannedSpan {
                start: off,
                end: off + target_len,
                replacement: norm_repl.clone(),
                edit_index: idx,
            });
            if !edit.replace_all {
                break;
            }
        }
    }

    if !errors.is_empty() {
        return Err(errors);
    }

    spans.sort_by_key(|s| (s.start, s.end));
    for pair in spans.windows(2) {
        if pair[0].end > pair[1].start {
            errors.push(format!(
                "edit[{}] and edit[{}] overlap in the file; combine neighboring edits into one edit",
                pair[0].edit_index, pair[1].edit_index
            ));
        }
    }
    if !errors.is_empty() {
        return Err(errors);
    }

    let match_lines: Vec<usize> = spans
        .iter()
        .map(|s| orig[..s.start].bytes().filter(|&b| b == b'\n').count() + 1)
        .collect();
    Ok((spans, match_lines))
}

/// Compute a single combined before/after `DiffPreview` for atomic multi-edit `edit_file`.
pub fn preview_batch_edit_diff(
    path: &str,
    edits: &[BatchEdit],
    roots: &[PathBuf],
) -> Result<Option<DiffPreview>, GuardError> {
    let p = guard_path(path, roots)?;
    if !p.is_file() || edits.is_empty() {
        return Ok(None);
    }
    let Ok(original_text) = std::fs::read_to_string(&p) else {
        return Ok(None);
    };
    let norm_orig = original_text.replace("\r\n", "\n");
    let Ok((spans, match_lines)) = plan_batch_edits(&norm_orig, edits) else {
        return Ok(None);
    };
    if spans.is_empty() {
        return Ok(None);
    }

    const MAX_LINES: usize = 80;
    let first_line = match_lines.first().copied().unwrap_or(1);
    let orig_lines: Vec<String> = norm_orig.lines().map(String::from).collect();
    let ctx_before_start = (first_line - 1).saturating_sub(2);
    let mut removed = Vec::new();
    let mut added = Vec::new();
    let mut truncated = false;

    for (i, sp) in spans.iter().enumerate() {
        if spans.len() > 1 {
            let line_no = match_lines.get(i).copied().unwrap_or(1);
            removed.push(format!("@@ edit {} (line {}) @@", i + 1, line_no));
            added.push(format!("@@ edit {} (line {}) @@", i + 1, line_no));
        }
        for l in norm_orig[sp.start..sp.end].lines() {
            if removed.len() < MAX_LINES {
                removed.push(l.to_string());
            } else {
                truncated = true;
            }
        }
        for l in sp.replacement.lines() {
            if added.len() < MAX_LINES {
                added.push(l.to_string());
            } else {
                truncated = true;
            }
        }
    }

    Ok(Some(DiffPreview {
        path: p.to_string_lossy().to_string(),
        is_new_file: false,
        start_line: first_line,
        context_before: orig_lines[ctx_before_start..(first_line - 1)].to_vec(),
        removed_lines: removed,
        added_lines: added,
        context_after: Vec::new(),
        truncated,
    }))
}

/// Apply multiple non-overlapping search-and-replace edits atomically (all succeed or none apply).
pub fn edit_file_batch(
    path: &str,
    edits: &[BatchEdit],
    roots: &[PathBuf],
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
    if edits.is_empty() {
        return Ok(json!({"ok": false, "error": "edits list cannot be empty"}));
    }

    let original_text = match std::fs::read_to_string(&p) {
        Ok(t) => t,
        Err(err) if err.kind() == std::io::ErrorKind::InvalidData => {
            return Ok(json!({"ok": false, "error": "File is not valid UTF-8 text"}));
        }
        Err(err) => return Ok(json!({"ok": false, "error": err.to_string()})),
    };
    let had_crlf = original_text.contains("\r\n");
    let norm_orig = original_text.replace("\r\n", "\n");

    let (spans, match_lines) = match plan_batch_edits(&norm_orig, edits) {
        Ok(plan) => plan,
        Err(errs) => {
            return Ok(json!({
                "ok": false,
                "error": format!("Atomic batch edit aborted (0 edits applied): {}", errs.join("; ")),
                "errors": errs,
                "path": p.to_string_lossy(),
            }));
        }
    };

    let mut updated_lf = norm_orig;
    for sp in spans.iter().rev() {
        updated_lf.replace_range(sp.start..sp.end, &sp.replacement);
    }

    let final_text = if had_crlf && !updated_lf.contains("\r\n") {
        updated_lf.replace('\n', "\r\n")
    } else {
        updated_lf
    };

    if let Err(err) = std::fs::write(&p, final_text.as_bytes()) {
        return Ok(json!({"ok": false, "error": err.to_string()}));
    }

    Ok(json!({
        "ok": true,
        "path": p.to_string_lossy(),
        "edits_applied": edits.len(),
        "replacements": spans.len(),
        "matched_lines": match_lines,
        "new_line_count": final_text.lines().count(),
    }))
}

/// Compute before/after `DiffPreview` for exact search-and-replace `edit_file` HITL cards.
pub fn preview_search_replace_diff(
    path: &str,
    target: &str,
    replacement: &str,
    replace_all: bool,
    roots: &[PathBuf],
) -> Result<Option<DiffPreview>, GuardError> {
    let p = guard_path(path, roots)?;
    if !p.is_file() || target.is_empty() {
        return Ok(None);
    }
    let Ok(original_text) = std::fs::read_to_string(&p) else {
        return Ok(None);
    };
    let (norm_orig, norm_target, norm_repl) = normalize_for_match(&original_text, target, replacement);
    let matches: Vec<usize> = norm_orig.match_indices(&norm_target).map(|(i, _)| i).collect();
    if matches.is_empty() || (!replace_all && matches.len() > 1) {
        return Ok(None);
    }

    let first_byte = matches[0];
    let start_line = norm_orig[..first_byte].bytes().filter(|&b| b == b'\n').count() + 1;
    let lines: Vec<String> = norm_orig.lines().map(String::from).collect();
    let target_line_count = norm_target.lines().count().max(1);
    let clamped_end = (start_line - 1 + target_line_count).min(lines.len());
    let ctx_before_start = (start_line - 1).saturating_sub(3);
    let ctx_after_end = (clamped_end + 3).min(lines.len());

    const MAX_LINES: usize = 80;
    let removed_all: Vec<String> = norm_target.lines().map(String::from).collect();
    let added_all: Vec<String> = norm_repl.lines().map(String::from).collect();
    let truncated = removed_all.len() > MAX_LINES || added_all.len() > MAX_LINES || matches.len() > 1;

    Ok(Some(DiffPreview {
        path: p.to_string_lossy().to_string(),
        is_new_file: false,
        start_line,
        context_before: lines[ctx_before_start..(start_line - 1)].to_vec(),
        removed_lines: removed_all.into_iter().take(MAX_LINES).collect(),
        added_lines: added_all.into_iter().take(MAX_LINES).collect(),
        context_after: lines[clamped_end..ctx_after_end].to_vec(),
        truncated,
    }))
}

fn normalize_for_match(orig: &str, target: &str, replacement: &str) -> (String, String, String) {
    if orig.contains(target) {
        return (orig.to_string(), target.to_string(), replacement.to_string());
    }
    // Tolerate CRLF vs LF mismatch seamlessly while preserving file's line ending style on write.
    (
        orig.replace("\r\n", "\n"),
        target.replace("\r\n", "\n"),
        replacement.replace("\r\n", "\n"),
    )
}

/// Exact search-and-replace file edit (eliminates line-number estimation errors).
pub fn edit_file(
    path: &str,
    target: &str,
    replacement: &str,
    replace_all: bool,
    roots: &[PathBuf],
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
    if target.is_empty() {
        return Ok(json!({"ok": false, "error": "target cannot be empty"}));
    }

    let original_text = match std::fs::read_to_string(&p) {
        Ok(t) => t,
        Err(err) if err.kind() == std::io::ErrorKind::InvalidData => {
            return Ok(json!({"ok": false, "error": "File is not valid UTF-8 text"}));
        }
        Err(err) => return Ok(json!({"ok": false, "error": err.to_string()})),
    };

    let had_crlf = original_text.contains("\r\n");
    let (norm_orig, norm_target, norm_repl) =
        normalize_for_match(&original_text, target, replacement);

    let match_offsets: Vec<usize> = norm_orig
        .match_indices(&norm_target)
        .map(|(idx, _)| idx)
        .collect();
    if match_offsets.is_empty() {
        return Ok(json!({
            "ok": false,
            "error": "Target text not found in file. Call read_file (which includes exact line numbers) and copy the exact target lines verbatim, including indentation.",
            "path": p.to_string_lossy(),
        }));
    }
    let match_lines: Vec<usize> = match_offsets
        .iter()
        .map(|&off| norm_orig[..off].bytes().filter(|&b| b == b'\n').count() + 1)
        .collect();

    if !replace_all && match_offsets.len() > 1 {
        return Ok(json!({
            "ok": false,
            "error": format!(
                "Target text matched {} times (at lines {:?}). Include 1-2 surrounding lines in `target` to make it unique, or set replace_all=true.",
                match_offsets.len(),
                match_lines
            ),
            "match_lines": match_lines,
            "path": p.to_string_lossy(),
        }));
    }

    let replaced_count = if replace_all { match_offsets.len() } else { 1 };
    let updated_lf = if replace_all {
        norm_orig.replace(&norm_target, &norm_repl)
    } else {
        norm_orig.replacen(&norm_target, &norm_repl, 1)
    };
    let final_text = if had_crlf && !updated_lf.contains("\r\n") {
        updated_lf.replace('\n', "\r\n")
    } else {
        updated_lf
    };

    if let Err(err) = std::fs::write(&p, final_text.as_bytes()) {
        return Ok(json!({"ok": false, "error": err.to_string()}));
    }

    let new_line_count = final_text.lines().count();
    Ok(json!({
        "ok": true,
        "path": p.to_string_lossy(),
        "replacements": replaced_count,
        "matched_lines": match_lines,
        "new_line_count": new_line_count,
    }))
}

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

        // Exact search-and-replace edit_file tests
        let sr_diff = preview_search_replace_diff(
            &f_in.to_string_lossy(),
            "updated2\nupdated3",
            "exact2\nexact3",
            false,
            &roots,
        )
        .unwrap()
        .unwrap();
        assert_eq!(sr_diff.start_line, 2);
        assert_eq!(sr_diff.removed_lines, vec!["updated2", "updated3"]);
        assert_eq!(sr_diff.added_lines, vec!["exact2", "exact3"]);

        let sr = edit_file(
            &f_in.to_string_lossy(),
            "updated2\nupdated3",
            "exact2\nexact3",
            false,
            &roots,
        )
        .unwrap();
        assert_eq!(sr["ok"], true);
        assert_eq!(sr["replacements"], 1);
        assert_eq!(
            std::fs::read_to_string(&f_in).unwrap(),
            "line1\nexact2\nexact3\nline4\n"
        );

        let miss = edit_file(&f_in.to_string_lossy(), "does-not-exist", "x", false, &roots).unwrap();
        assert_eq!(miss["ok"], false);

        assert!(edit_file_lines(&f_out.to_string_lossy(), 1, 1, "hacked", &roots, false).is_err());

        // Atomic batch edit test
        let batch_file = allowed.join("batch.rs");
        std::fs::write(&batch_file, "fn a() { 1 }\nfn b() { 2 }\nfn c() { 3 }\n").unwrap();
        let edits = vec![
            BatchEdit { target: "fn a() { 1 }".into(), replacement: "fn a() { 10 }".into(), replace_all: false },
            BatchEdit { target: "fn c() { 3 }".into(), replacement: "fn c() { 30 }".into(), replace_all: false },
        ];
        let diff_b = preview_batch_edit_diff(&batch_file.to_string_lossy(), &edits, &roots).unwrap().unwrap();
        assert_eq!(diff_b.start_line, 1);
        assert!(diff_b.added_lines.iter().any(|l| l.contains("30")));
        let res_b = edit_file_batch(&batch_file.to_string_lossy(), &edits, &roots).unwrap();
        assert_eq!(res_b["ok"], true);
        assert_eq!(res_b["replacements"], 2);
        assert_eq!(
            std::fs::read_to_string(&batch_file).unwrap(),
            "fn a() { 10 }\nfn b() { 2 }\nfn c() { 30 }\n"
        );

        // Atomic rollback when one edit fails
        let bad_edits = vec![
            BatchEdit { target: "fn a() { 10 }".into(), replacement: "fn a() { 99 }".into(), replace_all: false },
            BatchEdit { target: "missing_fn".into(), replacement: "x".into(), replace_all: false },
        ];
        let fail_b = edit_file_batch(&batch_file.to_string_lossy(), &bad_edits, &roots).unwrap();
        assert_eq!(fail_b["ok"], false);
        assert!(std::fs::read_to_string(&batch_file).unwrap().contains("fn a() { 10 }"));
    }
}
