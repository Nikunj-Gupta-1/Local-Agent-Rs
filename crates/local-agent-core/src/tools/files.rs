use crate::tools::guard::{guard_path, GuardError};
use chrono::{DateTime, Local};
use ignore::WalkBuilder;
use regex::RegexBuilder;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TreeNode {
    pub name: String,
    pub path: String,
    pub relative_path: String,
    pub is_dir: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<TreeNode>,
}

pub fn list_dir(path: &str, roots: &[PathBuf], max_entries: usize) -> Result<Value, GuardError> {
    let p = guard_path(path, roots)?;
    if !p.exists() {
        return Ok(json!({"ok": false, "error": format!("Path does not exist: {path}")}));
    }
    if !p.is_dir() {
        return Ok(json!({"ok": false, "error": format!("Not a directory: {path}")}));
    }

    let mut items: Vec<PathBuf> = match std::fs::read_dir(&p) {
        Ok(rd) => rd.filter_map(|e| e.ok().map(|x| x.path())).collect(),
        Err(err) => return Ok(json!({"ok": false, "error": err.to_string()})),
    };
    items.sort_by(|a, b| a.file_name().cmp(&b.file_name()));

    let total_entries = items.len();
    let truncated = max_entries > 0 && total_entries > max_entries;
    if truncated {
        items.truncate(max_entries);
    }

    let mut entries = Vec::with_capacity(items.len());
    for item in items {
        let name = item
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or_default()
            .to_string();
        let is_dir = item.is_dir();
        if is_dir {
            entries.push(json!({"name": name, "type": "dir"}));
        } else {
            let size = item.metadata().map(|m| m.len()).unwrap_or(0);
            entries.push(json!({"name": name, "type": "file", "size_bytes": size}));
        }
    }

    let mut res = json!({
        "ok": true,
        "path": p.to_string_lossy(),
        "entries": entries,
        "total_entries": total_entries,
    });
    if truncated {
        res["truncated"] = json!(true);
        res["note"] = json!(format!(
            "Showing first {} of {} entries.",
            res["entries"].as_array().map(|a| a.len()).unwrap_or(0),
            total_entries
        ));
    }
    Ok(res)
}

/// Build an expandable workspace directory tree for the SwiftUI sidebar (F6).
pub fn list_workspace_tree(
    root: &str,
    roots: &[PathBuf],
    max_depth: usize,
    max_nodes: usize,
) -> Result<Vec<TreeNode>, GuardError> {
    let base = guard_path(root, roots)?;
    if !base.is_dir() {
        return Ok(Vec::new());
    }
    let mut budget = max_nodes.max(1);
    Ok(build_tree_children(&base, &base, max_depth, &mut budget))
}

fn build_tree_children(
    dir: &Path,
    workspace_root: &Path,
    depth_left: usize,
    budget: &mut usize,
) -> Vec<TreeNode> {
    if depth_left == 0 || *budget == 0 {
        return Vec::new();
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut entries: Vec<(PathBuf, std::fs::FileType)> = rd
        .filter_map(|e| {
            let entry = e.ok()?;
            let ft = entry.file_type().ok()?;
            if ft.is_symlink() {
                return None;
            }
            Some((entry.path(), ft))
        })
        .collect();
    entries.sort_by(|(a, a_ft), (b, b_ft)| {
        let a_dir = a_ft.is_dir();
        let b_dir = b_ft.is_dir();
        b_dir
            .cmp(&a_dir)
            .then_with(|| {
                a.file_name()
                    .map(|s| s.to_string_lossy().to_ascii_lowercase())
                    .cmp(&b.file_name().map(|s| s.to_string_lossy().to_ascii_lowercase()))
            })
    });

    let mut nodes = Vec::new();
    for (entry, ft) in entries {
        if *budget == 0 {
            break;
        }
        let name = entry
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or_default()
            .to_string();
        if matches!(
            name.as_str(),
            ".git" | "node_modules" | "target" | "__pycache__" | ".DS_Store" | "venv" | ".build"
        ) {
            continue;
        }
        *budget = budget.saturating_sub(1);
        let is_dir = ft.is_dir();
        let relative = entry
            .strip_prefix(workspace_root)
            .unwrap_or(&entry)
            .to_string_lossy()
            .to_string();
        let children = if is_dir && depth_left > 1 {
            build_tree_children(&entry, workspace_root, depth_left - 1, budget)
        } else {
            Vec::new()
        };
        let size_bytes = if is_dir {
            None
        } else {
            std::fs::symlink_metadata(&entry).ok().map(|m| m.len())
        };
        nodes.push(TreeNode {
            name,
            path: entry.to_string_lossy().to_string(),
            relative_path: relative,
            is_dir,
            size_bytes,
            children,
        });
    }
    nodes
}

/// Fast `.gitignore`-aware filename search powered by `ignore::WalkBuilder`.
pub fn find_similar_files(
    query: &str,
    root: &str,
    roots: &[PathBuf],
    max_results: usize,
) -> Result<Value, GuardError> {
    let p = guard_path(root, roots)?;
    if !p.exists() {
        return Ok(json!({"ok": false, "error": format!("Root does not exist: {root}")}));
    }

    let words: Vec<String> = query
        .split_whitespace()
        .map(|w| w.to_ascii_lowercase())
        .filter(|w| w.len() > 2)
        .collect();
    let effective_words: Vec<String> = if words.is_empty() {
        query
            .split_whitespace()
            .map(|w| w.to_ascii_lowercase())
            .collect()
    } else {
        words
    };

    let mut matches = Vec::new();
    let walker = WalkBuilder::new(&p)
        .hidden(false)
        .git_ignore(true)
        .filter_entry(|e| {
            let name = e.file_name().to_string_lossy();
            !matches!(
                name.as_ref(),
                ".git" | "node_modules" | "target" | "__pycache__" | "venv" | ".build"
            )
        })
        .build();

    for entry in walker.flatten() {
        if !entry.file_type().map(|ft| ft.is_file()).unwrap_or(false) {
            continue;
        }
        let path = entry.path();
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or_default();
        let name_low = name.to_ascii_lowercase();
        if effective_words.iter().any(|w| name_low.contains(w)) {
            let size = path.metadata().map(|m| m.len()).unwrap_or(0);
            matches.push(json!({
                "path": path.to_string_lossy(),
                "name": name,
                "size_bytes": size,
            }));
            if matches.len() >= max_results {
                break;
            }
        }
    }

    Ok(json!({
        "ok": true,
        "query": query,
        "matches": matches,
    }))
}

/// Ripgrep-style bounded workspace content search (F1).
pub fn search_in_files(
    query: &str,
    root: &str,
    roots: &[PathBuf],
    file_glob: Option<&str>,
    max_matches: usize,
    max_bytes: usize,
) -> Result<Value, GuardError> {
    let p = guard_path(root, roots)?;
    if !p.exists() {
        return Ok(json!({"ok": false, "error": format!("Root does not exist: {root}")}));
    }
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return Ok(json!({"ok": false, "error": "Search query cannot be empty"}));
    }

    // Compile as case-insensitive regex, falling back cleanly to escaped literal if invalid regex.
    let re = match RegexBuilder::new(trimmed)
        .case_insensitive(true)
        .build()
        .or_else(|_| {
            RegexBuilder::new(&regex::escape(trimmed))
                .case_insensitive(true)
                .build()
        }) {
        Ok(r) => r,
        Err(err) => {
            return Ok(json!({
                "ok": false,
                "error": format!("Invalid or overly large search pattern: {err}")
            }));
        }
    };

    let glob_filter = file_glob
        .map(str::trim)
        .filter(|g| !g.is_empty())
        .map(glob_to_regex);

    let mut matches = Vec::new();
    let mut used_bytes = 0usize;
    let mut truncated = false;

    let walker = WalkBuilder::new(&p)
        .hidden(false)
        .git_ignore(true)
        .filter_entry(|e| {
            let name = e.file_name().to_string_lossy();
            !matches!(
                name.as_ref(),
                ".git" | "node_modules" | "target" | "__pycache__" | "venv" | ".build"
            )
        })
        .build();

    'walk: for entry in walker.flatten() {
        if !entry.file_type().map(|ft| ft.is_file()).unwrap_or(false) {
            continue;
        }
        let path = entry.path();
        if let Some(ref glob_re) = glob_filter {
            let name = path.file_name().and_then(|s| s.to_str()).unwrap_or_default();
            if !glob_re.is_match(name) {
                continue;
            }
        }
        // Skip binary / huge (>2MB) files cleanly
        if path.metadata().map(|m| m.len()).unwrap_or(0) > 2 * 1024 * 1024 {
            continue;
        }
        let Ok(raw) = std::fs::read(path) else {
            continue;
        };
        if raw.iter().take(1024).any(|&b| b == 0) {
            continue;
        }
        let text = String::from_utf8_lossy(&raw);
        for (idx, line) in text.lines().enumerate() {
            if re.is_match(line) {
                let snippet: String = line.trim().chars().take(240).collect();
                let item = json!({
                    "path": path.to_string_lossy(),
                    "line": idx + 1,
                    "text": snippet,
                });
                let item_bytes = item.to_string().len();
                if !matches.is_empty() && used_bytes + item_bytes > max_bytes {
                    truncated = true;
                    break 'walk;
                }
                used_bytes += item_bytes;
                matches.push(item);
                if matches.len() >= max_matches {
                    truncated = true;
                    break 'walk;
                }
            }
        }
    }

    let mut res = json!({
        "ok": true,
        "query": trimmed,
        "count": matches.len(),
        "matches": matches,
    });
    if truncated {
        res["truncated"] = json!(true);
    }
    Ok(res)
}

fn glob_to_regex(glob: &str) -> regex::Regex {
    let mut pattern = String::from("^");
    for ch in glob.chars() {
        match ch {
            '*' => pattern.push_str(".*"),
            '?' => pattern.push('.'),
            '.' | '+' | '(' | ')' | '|' | '^' | '$' | '{' | '}' | '[' | ']' | '\\' => {
                pattern.push('\\');
                pattern.push(ch);
            }
            c => pattern.push(c),
        }
    }
    pattern.push('$');
    RegexBuilder::new(&pattern)
        .case_insensitive(true)
        .build()
        .unwrap_or_else(|_| regex::Regex::new(".*").unwrap())
}

pub fn read_file(path: &str, roots: &[PathBuf], max_bytes: usize) -> Result<Value, GuardError> {
    let p = guard_path(path, roots)?;
    if !p.exists() {
        return Ok(json!({"ok": false, "error": format!("File does not exist: {path}")}));
    }
    if !p.is_file() {
        return Ok(json!({"ok": false, "error": format!("Not a file: {path}")}));
    }

    let total_bytes = std::fs::metadata(&p).map(|m| m.len() as usize).unwrap_or(0);
    let file = match std::fs::File::open(&p) {
        Ok(f) => f,
        Err(err) => return Ok(json!({"ok": false, "error": format!("Could not read file: {err}")})),
    };
    let read_cap = max_bytes.saturating_add(1);
    let mut raw = Vec::with_capacity(read_cap.min(total_bytes.saturating_add(1)).min(262_144));
    if let Err(err) = file.take(read_cap as u64).read_to_end(&mut raw) {
        return Ok(json!({"ok": false, "error": format!("Could not read file: {err}")}));
    }

    let truncated = raw.len() > max_bytes || total_bytes > max_bytes;
    let mut cut = raw.len().min(max_bytes);
    // Avoid splitting a multi-byte UTF-8 sequence when truncating.
    if truncated && cut > 0 {
        let mut back = 0usize;
        while cut > 0 && back < 4 && std::str::from_utf8(&raw[cut.saturating_sub(4)..cut]).is_err() {
            if (raw[cut - 1] & 0b1100_0000) == 0b1000_0000 {
                cut -= 1;
                back += 1;
            } else if (raw[cut - 1] & 0b1000_0000) != 0 {
                cut -= 1;
                break;
            } else {
                break;
            }
        }
    }
    let chunk = &raw[..cut];
    let content = String::from_utf8_lossy(chunk).into_owned();

    Ok(json!({
        "ok": true,
        "path": p.to_string_lossy(),
        "content": content,
        "truncated": truncated,
        "total_bytes": total_bytes.max(raw.len()),
        "returned_bytes": chunk.len(),
    }))
}

pub fn stat_file(path: &str, roots: &[PathBuf]) -> Result<Value, GuardError> {
    let p = guard_path(path, roots)?;
    if !p.exists() {
        return Ok(json!({"ok": false, "error": format!("Path does not exist: {path}")}));
    }
    let meta = match std::fs::metadata(&p) {
        Ok(m) => m,
        Err(err) => return Ok(json!({"ok": false, "error": err.to_string()})),
    };

    let modified = meta
        .modified()
        .ok()
        .map(|st| DateTime::<Local>::from(st).to_rfc3339())
        .unwrap_or_default();

    const MAX_STAT_SCAN_BYTES: u64 = 4 * 1024 * 1024;
    let (total_lines, word_count) = if p.is_file() && meta.len() <= MAX_STAT_SCAN_BYTES {
        match std::fs::File::open(&p) {
            Ok(f) => {
                let mut reader = BufReader::new(f);
                let mut lines = 0usize;
                let mut words = 0usize;
                let mut is_binary = false;
                let mut buf = Vec::new();
                while reader.read_until(b'\n', &mut buf).unwrap_or(0) > 0 {
                    lines += 1;
                    if !is_binary {
                        if lines <= 4 && buf.iter().take(512).any(|&b| b == 0) {
                            is_binary = true;
                        } else if let Ok(s) = std::str::from_utf8(&buf) {
                            words += s.split_whitespace().count();
                        }
                    }
                    buf.clear();
                }
                (Some(lines), if is_binary { None } else { Some(words) })
            }
            Err(_) => (None, None),
        }
    } else {
        (None, None)
    };

    let suffix = p
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| format!(".{s}"))
        .unwrap_or_default();

    Ok(json!({
        "ok": true,
        "path": p.to_string_lossy(),
        "size_bytes": meta.len(),
        "modified": modified,
        "is_dir": p.is_dir(),
        "suffix": suffix,
        "total_lines": total_lines,
        "word_count": word_count,
    }))
}

pub fn read_file_lines(
    path: &str,
    roots: &[PathBuf],
    start_line: usize,
    end_line: usize,
    max_lines: usize,
    max_bytes: usize,
) -> Result<Value, GuardError> {
    let p = guard_path(path, roots)?;
    if !p.exists() {
        return Ok(json!({"ok": false, "error": format!("File does not exist: {path}")}));
    }
    if !p.is_file() {
        return Ok(json!({"ok": false, "error": format!("Not a file: {path}")}));
    }
    if start_line < 1 {
        return Ok(json!({"ok": false, "error": "start_line must be >= 1"}));
    }
    if end_line < start_line {
        return Ok(json!({"ok": false, "error": "end_line must be >= start_line"}));
    }

    let file = match std::fs::File::open(&p) {
        Ok(f) => f,
        Err(err) => return Ok(json!({"ok": false, "error": format!("Could not read file: {err}")})),
    };
    let mut reader = BufReader::new(file);
    let mut raw_line = Vec::new();
    let mut total_lines = 0usize;
    let mut content = String::new();
    let mut kept_count = 0usize;
    let mut truncated = false;

    let max_allowed_end = if max_lines > 0 {
        end_line.min(start_line.saturating_add(max_lines - 1))
    } else {
        end_line
    };

    loop {
        raw_line.clear();
        let n = match reader.read_until(b'\n', &mut raw_line) {
            Ok(0) => break,
            Ok(n) => n,
            Err(err) => {
                return Ok(json!({"ok": false, "error": format!("Could not read file: {err}")}));
            }
        };
        if n == 0 {
            break;
        }
        total_lines += 1;

        if total_lines < start_line || total_lines > end_line {
            continue;
        }
        if total_lines > max_allowed_end {
            truncated = true;
            continue;
        }

        let ln_str = String::from_utf8_lossy(&raw_line);
        if max_bytes > 0 {
            if content.len() + ln_str.len() > max_bytes && kept_count > 0 {
                truncated = true;
                continue;
            }
            if !truncated {
                content.push_str(&ln_str);
                kept_count += 1;
                if content.len() > max_bytes {
                    let mut cut = max_bytes;
                    while cut > 0 && !content.is_char_boundary(cut) {
                        cut -= 1;
                    }
                    content.truncate(cut);
                    truncated = true;
                }
            }
        } else {
            content.push_str(&ln_str);
            kept_count += 1;
        }
    }

    let requested_end = end_line.min(total_lines);
    let effective_end = if kept_count > 0 {
        start_line + kept_count - 1
    } else {
        requested_end
    };

    let mut res = json!({
        "ok": true,
        "path": p.to_string_lossy(),
        "start_line": start_line,
        "end_line": effective_end,
        "total_lines": total_lines,
        "content": content,
    });
    if truncated {
        res["truncated"] = json!(true);
        res["note"] = json!(format!(
            "Range capped at line {effective_end} (requested up to {requested_end}) \
             to stay within context limits. Call read_file_lines from line {} for more.",
            effective_end + 1
        ));
    }
    Ok(res)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_stat_read_lines_and_search_in_files() {
        let td = tempfile::tempdir().unwrap();
        let root = td.path().to_path_buf();
        let roots = vec![root.clone()];

        for i in 0..75 {
            std::fs::write(root.join(format!("f_{i:03}.txt")), "hi").unwrap();
        }
        let big = root.join("big.rs");
        let lines: Vec<String> = (1..=250).map(|i| format!("let val_{i} = {i}; // marker_{i}")).collect();
        std::fs::write(&big, lines.join("\n")).unwrap();

        let listed = list_dir(&root.to_string_lossy(), &roots, 60).unwrap();
        assert_eq!(listed["ok"], true);
        assert_eq!(listed["truncated"], true);
        assert_eq!(listed["entries"].as_array().unwrap().len(), 60);

        let st = stat_file(&big.to_string_lossy(), &roots).unwrap();
        assert_eq!(st["total_lines"], 250);

        let capped = read_file_lines(&big.to_string_lossy(), &roots, 1, 250, 150, 12_000).unwrap();
        assert_eq!(capped["truncated"], true);
        assert_eq!(capped["end_line"], 150);

        let searched =
            search_in_files("marker_200", &root.to_string_lossy(), &roots, Some("*.rs"), 20, 8_000)
                .unwrap();
        assert_eq!(searched["ok"], true);
        assert_eq!(searched["count"], 1);
        assert_eq!(searched["matches"][0]["line"], 200);

        let found = find_similar_files("big", &root.to_string_lossy(), &roots, 10).unwrap();
        assert_eq!(found["matches"][0]["name"], "big.rs");
    }
}
