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

/// Ripgrep-style bounded workspace content search (F1), with optional ±context lines.
#[allow(clippy::too_many_arguments)]
pub fn search_in_files(
    query: &str,
    root: &str,
    roots: &[PathBuf],
    file_glob: Option<&str>,
    context_lines: usize,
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
    let ctx_n = context_lines.min(5);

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
        let all_lines: Vec<&str> = text.lines().collect();
        for (idx, line) in all_lines.iter().enumerate() {
            if re.is_match(line) {
                let snippet: String = line.trim().chars().take(240).collect();
                let mut item = json!({
                    "path": path.to_string_lossy(),
                    "line": idx + 1,
                    "text": snippet,
                });
                if ctx_n > 0 {
                    let lo = idx.saturating_sub(ctx_n);
                    let hi = (idx + ctx_n + 1).min(all_lines.len());
                    let ctx_block: Vec<String> = (lo..hi)
                        .map(|i| {
                            let mark = if i == idx { ">" } else { " " };
                            let t: String = all_lines[i].chars().take(200).collect();
                            format!("{mark}{:>4} | {t}", i + 1)
                        })
                        .collect();
                    item["context"] = json!(ctx_block.join("\n"));
                }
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

pub fn format_with_line_numbers(text: &str, start_line: usize) -> String {
    if text.is_empty() {
        return String::new();
    }
    let mut out = String::with_capacity(text.len() + 64);
    for (line_no, segment) in (start_line..).zip(text.split_inclusive('\n')) {
        out.push_str(&format!("{line_no:>4} | {segment}"));
    }
    out
}

pub fn read_file(path: &str, roots: &[PathBuf], max_bytes: usize) -> Result<Value, GuardError> {
    read_file_with_options(path, roots, max_bytes, true)
}

pub fn read_file_with_options(
    path: &str,
    roots: &[PathBuf],
    max_bytes: usize,
    include_line_numbers: bool,
) -> Result<Value, GuardError> {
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
    let raw_content = String::from_utf8_lossy(chunk).into_owned();
    let total_lines = if raw_content.is_empty() {
        0
    } else {
        raw_content.split_inclusive('\n').count()
    };
    let content = if include_line_numbers {
        format_with_line_numbers(&raw_content, 1)
    } else {
        raw_content
    };

    Ok(json!({
        "ok": true,
        "path": p.to_string_lossy(),
        "content": content,
        "line_numbered": include_line_numbers,
        "total_lines": total_lines,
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
    read_file_lines_with_options(path, roots, start_line, end_line, max_lines, max_bytes, true)
}

#[allow(clippy::too_many_arguments)]
pub fn read_file_lines_with_options(
    path: &str,
    roots: &[PathBuf],
    start_line: usize,
    end_line: usize,
    max_lines: usize,
    max_bytes: usize,
    include_line_numbers: bool,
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

        let ln_raw = String::from_utf8_lossy(&raw_line);
        let ln_str = if include_line_numbers {
            format!("{total_lines:>4} | {ln_raw}")
        } else {
            ln_raw.into_owned()
        };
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
        "line_numbered": include_line_numbers,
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

/// Bounded recursive directory tree in a single tool call (skips `.git`, `node_modules`, `target`, etc.).
pub fn list_tree(
    path: &str,
    roots: &[PathBuf],
    max_depth: usize,
    max_entries: usize,
) -> Result<Value, GuardError> {
    let p = guard_path(path, roots)?;
    if !p.exists() {
        return Ok(json!({"ok": false, "error": format!("Path does not exist: {path}")}));
    }
    if !p.is_dir() {
        return Ok(json!({"ok": false, "error": format!("Not a directory: {path}")}));
    }
    let depth_cap = max_depth.clamp(1, 8);
    let entry_cap = max_entries.clamp(1, 500);
    let mut budget = entry_cap;
    let nodes = build_tree_children(&p, &p, depth_cap, &mut budget);
    let shown = entry_cap - budget;
    let truncated = budget == 0;

    fn render_nodes(nodes: &[TreeNode], prefix: &str, out: &mut Vec<String>) {
        let len = nodes.len();
        for (idx, n) in nodes.iter().enumerate() {
            let is_last = idx + 1 == len;
            let branch = if is_last { "└── " } else { "├── " };
            let suffix = if n.is_dir {
                "/".to_string()
            } else if let Some(sz) = n.size_bytes {
                format!(" ({sz} B)")
            } else {
                String::new()
            };
            out.push(format!("{prefix}{branch}{}{suffix}", n.name));
            if !n.children.is_empty() {
                let next_prefix = format!("{prefix}{}", if is_last { "    " } else { "│   " });
                render_nodes(&n.children, &next_prefix, out);
            }
        }
    }

    let mut lines = vec![format!("{}/", p.to_string_lossy())];
    render_nodes(&nodes, "", &mut lines);
    if truncated {
        lines.push(format!("... (truncated at {entry_cap} entries)"));
    }

    Ok(json!({
        "ok": true,
        "path": p.to_string_lossy(),
        "shown_entries": shown,
        "truncated": truncated,
        "tree": lines.join("\n"),
    }))
}

pub fn make_dir(path: &str, roots: &[PathBuf]) -> Result<Value, GuardError> {
    let p = guard_path(path, roots)?;
    if p.exists() && !p.is_dir() {
        return Ok(json!({"ok": false, "error": format!("Path already exists as a file: {path}")}));
    }
    match std::fs::create_dir_all(&p) {
        Ok(()) => Ok(json!({"ok": true, "path": p.to_string_lossy()})),
        Err(err) => Ok(json!({"ok": false, "error": err.to_string()})),
    }
}

pub fn move_file(from: &str, to: &str, roots: &[PathBuf]) -> Result<Value, GuardError> {
    let src = guard_path(from, roots)?;
    let dst = guard_path(to, roots)?;
    if !src.exists() {
        return Ok(json!({"ok": false, "error": format!("Source does not exist: {from}")}));
    }
    if let Some(parent) = dst.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    match std::fs::rename(&src, &dst) {
        Ok(()) => Ok(json!({
            "ok": true,
            "from": src.to_string_lossy(),
            "to": dst.to_string_lossy(),
        })),
        Err(err) => Ok(json!({"ok": false, "error": err.to_string()})),
    }
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> std::io::Result<usize> {
    std::fs::create_dir_all(dst)?;
    let mut count = 0usize;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let ft = entry.file_type()?;
        if ft.is_symlink() {
            continue;
        }
        let target = dst.join(entry.file_name());
        if ft.is_dir() {
            count += copy_dir_recursive(&entry.path(), &target)?;
        } else if ft.is_file() {
            std::fs::copy(entry.path(), &target)?;
            count += 1;
        }
    }
    Ok(count)
}

pub fn copy_file(from: &str, to: &str, roots: &[PathBuf]) -> Result<Value, GuardError> {
    let src = guard_path(from, roots)?;
    let dst = guard_path(to, roots)?;
    if !src.exists() {
        return Ok(json!({"ok": false, "error": format!("Source does not exist: {from}")}));
    }
    if let Some(parent) = dst.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if src.is_dir() {
        match copy_dir_recursive(&src, &dst) {
            Ok(files) => Ok(json!({
                "ok": true,
                "from": src.to_string_lossy(),
                "to": dst.to_string_lossy(),
                "files_copied": files,
            })),
            Err(err) => Ok(json!({"ok": false, "error": err.to_string()})),
        }
    } else {
        match std::fs::copy(&src, &dst) {
            Ok(bytes) => Ok(json!({
                "ok": true,
                "from": src.to_string_lossy(),
                "to": dst.to_string_lossy(),
                "bytes_copied": bytes,
            })),
            Err(err) => Ok(json!({"ok": false, "error": err.to_string()})),
        }
    }
}

pub fn delete_file(path: &str, recursive: bool, roots: &[PathBuf]) -> Result<Value, GuardError> {
    let p = guard_path(path, roots)?;
    if p.file_name()
        .and_then(|s| s.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case(crate::scratchpad::SCRATCHPAD_NAME))
    {
        return Err(GuardError::InvalidTraversal(
            "Direct deletion of scratchpad.md is forbidden.".to_string(),
        ));
    }
    // Never delete a workspace root itself!
    for root in roots {
        if let Ok(canon_root) = std::fs::canonicalize(root)
            && canon_root == p
        {
            return Err(GuardError::InvalidTraversal(
                "Deleting the workspace root directory itself is forbidden.".to_string(),
            ));
        }
    }
    if !p.exists() {
        return Ok(json!({"ok": false, "error": format!("Path does not exist: {path}")}));
    }
    if p.is_dir() {
        let res = if recursive {
            std::fs::remove_dir_all(&p)
        } else {
            std::fs::remove_dir(&p)
        };
        match res {
            Ok(()) => Ok(json!({"ok": true, "deleted": p.to_string_lossy(), "was_dir": true})),
            Err(err) => Ok(json!({
                "ok": false,
                "error": if !recursive {
                    format!("{err} (pass recursive=true to delete a non-empty directory)")
                } else {
                    err.to_string()
                }
            })),
        }
    } else {
        match std::fs::remove_file(&p) {
            Ok(()) => Ok(json!({"ok": true, "deleted": p.to_string_lossy(), "was_dir": false})),
            Err(err) => Ok(json!({"ok": false, "error": err.to_string()})),
        }
    }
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

        let searched = search_in_files(
            "marker_200",
            &root.to_string_lossy(),
            &roots,
            Some("*.rs"),
            1,
            20,
            8_000,
        )
        .unwrap();
        assert_eq!(searched["ok"], true);
        assert_eq!(searched["count"], 1);
        assert_eq!(searched["matches"][0]["line"], 200);
        assert!(searched["matches"][0]["context"].as_str().unwrap().contains("200 |"));

        let numbered = read_file(&big.to_string_lossy(), &roots, 4_000).unwrap();
        assert_eq!(numbered["line_numbered"], true);
        assert!(numbered["content"].as_str().unwrap().starts_with("   1 | let val_1"));

        let plain = read_file_with_options(&big.to_string_lossy(), &roots, 4_000, false).unwrap();
        assert_eq!(plain["line_numbered"], false);
        assert!(plain["content"].as_str().unwrap().starts_with("let val_1"));

        let tree = list_tree(&root.to_string_lossy(), &roots, 2, 10).unwrap();
        assert_eq!(tree["ok"], true);
        assert_eq!(tree["truncated"], true);

        let sub = root.join("nested").join("dir");
        assert_eq!(make_dir(&sub.to_string_lossy(), &roots).unwrap()["ok"], true);
        let copied = sub.join("big_copy.rs");
        assert_eq!(
            copy_file(&big.to_string_lossy(), &copied.to_string_lossy(), &roots).unwrap()["ok"],
            true
        );
        let moved = sub.join("big_moved.rs");
        assert_eq!(
            move_file(&copied.to_string_lossy(), &moved.to_string_lossy(), &roots).unwrap()["ok"],
            true
        );
        assert_eq!(delete_file(&moved.to_string_lossy(), false, &roots).unwrap()["ok"], true);

        let found = find_similar_files("big", &root.to_string_lossy(), &roots, 10).unwrap();
        assert_eq!(found["matches"][0]["name"], "big.rs");
    }
}
