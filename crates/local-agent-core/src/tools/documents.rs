use crate::tools::guard::{guard_path, GuardError};
use quick_xml::events::Event;
use quick_xml::Reader;
use serde_json::{json, Value};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio_util::sync::CancellationToken;
use url::Url;
use zip::ZipArchive;

const MAX_DOWNLOAD_BYTES: usize = 25 * 1024 * 1024;
const MAX_DOC_FILE_BYTES: u64 = 25 * 1024 * 1024;

fn extract_docx_text(path: &Path) -> Result<String, String> {
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut archive = ZipArchive::new(file).map_err(|e| format!("Invalid DOCX zip: {e}"))?;
    let mut doc_xml = String::new();
    archive
        .by_name("word/document.xml")
        .map_err(|e| format!("Missing word/document.xml: {e}"))?
        .read_to_string(&mut doc_xml)
        .map_err(|e| e.to_string())?;

    let mut reader = Reader::from_str(&doc_xml);
    let mut out = String::new();
    let mut buf = Vec::new();
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Text(e)) => {
                if let Ok(t) = e.unescape() {
                    out.push_str(&t);
                }
            }
            Ok(Event::End(e)) => {
                let name = e.name();
                if name.as_ref().ends_with(b"p") || name.as_ref().ends_with(b"tr") {
                    out.push('\n');
                } else if name.as_ref().ends_with(b"tc") {
                    out.push('\t');
                }
            }
            Ok(Event::Empty(e)) => {
                let name = e.name();
                if name.as_ref().ends_with(b"br") || name.as_ref().ends_with(b"cr") {
                    out.push('\n');
                } else if name.as_ref().ends_with(b"tab") {
                    out.push('\t');
                }
            }
            Ok(Event::Eof) => break,
            Err(err) => return Err(format!("DOCX XML error: {err}")),
            _ => {}
        }
        buf.clear();
    }
    Ok(out.trim().to_string())
}

fn extract_xlsx_text(path: &Path) -> Result<(String, usize), String> {
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut archive = ZipArchive::new(file).map_err(|e| format!("Invalid XLSX zip: {e}"))?;

    // 1. Parse optional sharedStrings.xml
    let mut shared: Vec<String> = Vec::new();
    if let Ok(mut ss_entry) = archive.by_name("xl/sharedStrings.xml") {
        let mut xml = String::new();
        let _ = ss_entry.read_to_string(&mut xml);
        let mut reader = Reader::from_str(&xml);
        let mut buf = Vec::new();
        let mut in_si = false;
        let mut current = String::new();
        loop {
            match reader.read_event_into(&mut buf) {
                Ok(Event::Start(e)) if e.name().as_ref().ends_with(b"si") => {
                    in_si = true;
                    current.clear();
                }
                Ok(Event::Text(e)) if in_si => {
                    if let Ok(t) = e.unescape() {
                        current.push_str(&t);
                    }
                }
                Ok(Event::End(e)) if e.name().as_ref().ends_with(b"si") => {
                    shared.push(current.clone());
                    in_si = false;
                }
                Ok(Event::Eof) => break,
                _ => {}
            }
            buf.clear();
        }
    }

    // 2. Collect sheet XML entries
    let mut sheet_names: Vec<String> = (0..archive.len())
        .filter_map(|i| {
            let name = archive.by_index(i).ok()?.name().to_string();
            if name.starts_with("xl/worksheets/sheet") && name.ends_with(".xml") {
                Some(name)
            } else {
                None
            }
        })
        .collect();
    sheet_names.sort();

    let mut out = String::new();
    for (idx, sname) in sheet_names.iter().enumerate() {
        let Ok(mut entry) = archive.by_name(sname) else {
            continue;
        };
        let mut xml = String::new();
        let _ = entry.read_to_string(&mut xml);
        out.push_str(&format!("### Sheet {} ({sname})\n", idx + 1));

        let mut reader = Reader::from_str(&xml);
        let mut buf = Vec::new();
        let mut cell_is_shared = false;
        let mut in_val = false;
        let mut row_cells: Vec<String> = Vec::new();
        let mut cell_val = String::new();

        loop {
            match reader.read_event_into(&mut buf) {
                Ok(Event::Start(e)) => {
                    let n = e.name();
                    if n.as_ref().ends_with(b"row") {
                        row_cells.clear();
                    } else if n.as_ref() == b"c" || n.as_ref().ends_with(b":c") {
                        cell_is_shared = e.attributes().flatten().any(|a| {
                            a.key.as_ref() == b"t" && a.value.as_ref() == b"s"
                        });
                        cell_val.clear();
                    } else if n.as_ref() == b"v"
                        || n.as_ref().ends_with(b":v")
                        || n.as_ref() == b"t"
                        || n.as_ref().ends_with(b":t")
                    {
                        in_val = true;
                    }
                }
                Ok(Event::Text(e)) if in_val => {
                    if let Ok(t) = e.unescape() {
                        cell_val.push_str(&t);
                    }
                }
                Ok(Event::End(e)) => {
                    let n = e.name();
                    if n.as_ref() == b"v"
                        || n.as_ref().ends_with(b":v")
                        || n.as_ref() == b"t"
                        || n.as_ref().ends_with(b":t")
                    {
                        in_val = false;
                    } else if n.as_ref() == b"c" || n.as_ref().ends_with(b":c") {
                        let resolved = if cell_is_shared {
                            cell_val
                                .trim()
                                .parse::<usize>()
                                .ok()
                                .and_then(|i| shared.get(i))
                                .cloned()
                                .unwrap_or_else(|| cell_val.clone())
                        } else {
                            cell_val.clone()
                        };
                        row_cells.push(resolved);
                    } else if n.as_ref().ends_with(b"row") && !row_cells.is_empty() {
                        out.push_str(&row_cells.join(" | "));
                        out.push('\n');
                    }
                }
                Ok(Event::Eof) => break,
                _ => {}
            }
            buf.clear();
        }
        out.push('\n');
    }

    Ok((out.trim().to_string(), sheet_names.len()))
}

fn format_csv_preview(raw: &str, delimiter: char) -> (String, usize) {
    let mut lines: Vec<&str> = raw.lines().collect();
    let total_rows = lines.len();
    if lines.len() > 200 {
        lines.truncate(200);
    }
    let mut out = String::new();
    for (idx, line) in lines.iter().enumerate() {
        let cols: Vec<&str> = line.split(delimiter).map(str::trim).collect();
        out.push_str(&format!("| {} |\n", cols.join(" | ")));
        if idx == 0 {
            let sep = vec!["---"; cols.len().max(1)].join(" | ");
            out.push_str(&format!("| {sep} |\n"));
        }
    }
    (out, total_rows)
}

/// Native Rust document text extractor for `.pdf`, `.docx`, `.xlsx`, `.csv`, and `.tsv`.
pub fn read_document(
    path: &str,
    roots: &[PathBuf],
    max_chars: usize,
) -> Result<Value, GuardError> {
    let p = guard_path(path, roots)?;
    if !p.exists() {
        return Ok(json!({"ok": false, "error": format!("File does not exist: {path}")}));
    }
    if !p.is_file() {
        return Ok(json!({"ok": false, "error": format!("Not a file: {path}")}));
    }
    let size = std::fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
    if size > MAX_DOC_FILE_BYTES {
        return Ok(json!({
            "ok": false,
            "error": format!("File is too large ({size} bytes; max {MAX_DOC_FILE_BYTES} bytes)."),
        }));
    }

    let ext = p
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let cap = max_chars.clamp(500, 40_000);

    let (text, format_label, meta) = match ext.as_str() {
        "pdf" => match pdf_extract::extract_text(&p) {
            Ok(t) => (t, "pdf", json!({})),
            Err(err) => {
                return Ok(json!({
                    "ok": false,
                    "error": format!("Failed to extract PDF text: {err}"),
                }));
            }
        },
        "docx" => match extract_docx_text(&p) {
            Ok(t) => (t, "docx", json!({})),
            Err(err) => return Ok(json!({"ok": false, "error": err})),
        },
        "xlsx" => match extract_xlsx_text(&p) {
            Ok((t, sheets)) => (t, "xlsx", json!({"sheet_count": sheets})),
            Err(err) => return Ok(json!({"ok": false, "error": err})),
        },
        "csv" | "tsv" => match std::fs::read_to_string(&p) {
            Ok(raw) => {
                let delim = if ext == "tsv" { '\t' } else { ',' };
                let (tbl, rows) = format_csv_preview(&raw, delim);
                (tbl, if ext == "tsv" { "tsv" } else { "csv" }, json!({"total_rows": rows}))
            }
            Err(err) => return Ok(json!({"ok": false, "error": err.to_string()})),
        },
        _ => {
            return Ok(json!({
                "ok": false,
                "error": format!("Unsupported document extension '.{ext}'. Supported: .pdf, .docx, .xlsx, .csv, .tsv (use read_file for plain text)."),
            }));
        }
    };

    let total_chars = text.chars().count();
    let truncated = total_chars > cap;
    let content: String = text.chars().take(cap).collect();

    Ok(json!({
        "ok": true,
        "path": p.to_string_lossy(),
        "format": format_label,
        "size_bytes": size,
        "total_chars": total_chars,
        "truncated": truncated,
        "meta": meta,
        "content": content,
    }))
}

/// Download a file from `http://`/`https://` to a guarded workspace destination (max 25 MB).
pub async fn download_file(
    url_str: &str,
    dest_path: &str,
    roots: &[PathBuf],
    cancel: CancellationToken,
) -> Result<Value, GuardError> {
    let dest = guard_path(dest_path, roots)?;
    let parsed = match Url::parse(url_str.trim()) {
        Ok(u) if matches!(u.scheme(), "http" | "https") => u,
        _ => return Ok(json!({"ok": false, "error": "URL must be a valid http:// or https:// URL"})),
    };
    let client = match reqwest::Client::builder()
        .timeout(Duration::from_secs(60))
        .user_agent("LocalAgent/1.6")
        .build()
    {
        Ok(c) => c,
        Err(err) => return Ok(json!({"ok": false, "error": err.to_string()})),
    };

    let resp = tokio::select! {
        biased;
        _ = cancel.cancelled() => {
            return Ok(json!({"ok": false, "cancelled": true, "error": "Download cancelled."}));
        }
        r = client.get(parsed.clone()).send() => r,
    };

    let resp = match resp {
        Ok(r) if r.status().is_success() => r,
        Ok(r) => {
            return Ok(json!({
                "ok": false,
                "error": format!("HTTP {} downloading {}", r.status().as_u16(), parsed),
            }));
        }
        Err(err) => return Ok(json!({"ok": false, "error": err.to_string()})),
    };

    let bytes = match resp.bytes().await {
        Ok(b) => b,
        Err(err) => return Ok(json!({"ok": false, "error": err.to_string()})),
    };
    if bytes.len() > MAX_DOWNLOAD_BYTES {
        return Ok(json!({
            "ok": false,
            "error": format!("Downloaded file exceeds 25 MB safety limit ({} bytes).", bytes.len()),
        }));
    }
    if let Some(parent) = dest.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Err(err) = std::fs::write(&dest, &bytes) {
        return Ok(json!({"ok": false, "error": err.to_string()}));
    }
    Ok(json!({
        "ok": true,
        "url": parsed.as_str(),
        "path": dest.to_string_lossy(),
        "bytes_written": bytes.len(),
    }))
}

pub async fn clipboard_read() -> Value {
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let out = tokio::process::Command::new("powershell.exe")
            .args([
                "-NoLogo",
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "[Console]::OutputEncoding=[System.Text.UTF8Encoding]::new($false); $t = Get-Clipboard -Raw; if ($null -ne $t) { [Console]::Out.Write($t) }",
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .await;
        match out {
            Ok(o) if o.status.success() => {
                let text = String::from_utf8_lossy(&o.stdout).into_owned();
                let capped: String = text.chars().take(12_000).collect();
                json!({"ok": true, "content": capped, "truncated": text.chars().count() > 12_000})
            }
            Ok(o) => json!({"ok": false, "error": String::from_utf8_lossy(&o.stderr).trim()}),
            Err(err) => json!({"ok": false, "error": err.to_string()}),
        }
    }
    #[cfg(not(windows))]
    {
        let out = tokio::process::Command::new("pbpaste").output().await;
        match out {
            Ok(o) if o.status.success() => {
                let text = String::from_utf8_lossy(&o.stdout).into_owned();
                let capped: String = text.chars().take(12_000).collect();
                json!({"ok": true, "content": capped, "truncated": text.chars().count() > 12_000})
            }
            Ok(o) => json!({"ok": false, "error": String::from_utf8_lossy(&o.stderr).trim()}),
            Err(err) => json!({"ok": false, "error": err.to_string()}),
        }
    }
}

pub async fn clipboard_write(text: &str) -> Value {
    use tokio::io::AsyncWriteExt;
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let mut child = match tokio::process::Command::new("powershell.exe")
            .args([
                "-NoLogo",
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "[Console]::InputEncoding=[System.Text.UTF8Encoding]::new($false); $t = [Console]::In.ReadToEnd(); Set-Clipboard -Value $t",
            ])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
        {
            Ok(c) => c,
            Err(err) => return json!({"ok": false, "error": err.to_string()}),
        };
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(text.as_bytes()).await;
        }
        match child.wait_with_output().await {
            Ok(o) if o.status.success() => json!({"ok": true, "chars_written": text.chars().count()}),
            Ok(o) => json!({"ok": false, "error": String::from_utf8_lossy(&o.stderr).trim()}),
            Err(err) => json!({"ok": false, "error": err.to_string()}),
        }
    }
    #[cfg(not(windows))]
    {
        let mut child = match tokio::process::Command::new("pbcopy")
            .stdin(std::process::Stdio::piped())
            .spawn()
        {
            Ok(c) => c,
            Err(err) => return json!({"ok": false, "error": err.to_string()}),
        };
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(text.as_bytes()).await;
        }
        match child.wait().await {
            Ok(s) if s.success() => json!({"ok": true, "chars_written": text.chars().count()}),
            Ok(_) => json!({"ok": false, "error": "pbcopy failed"}),
            Err(err) => json!({"ok": false, "error": err.to_string()}),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::write::SimpleFileOptions;

    #[test]
    fn reads_csv_docx_and_xlsx_fixtures() {
        let td = tempfile::tempdir().unwrap();
        let roots = vec![td.path().to_path_buf()];

        // CSV test
        let csv_p = td.path().join("data.csv");
        std::fs::write(&csv_p, "name,score\nAlice,95\nBob,88\n").unwrap();
        let csv_res = read_document(&csv_p.to_string_lossy(), &roots, 4_000).unwrap();
        assert_eq!(csv_res["ok"], true);
        assert!(csv_res["content"].as_str().unwrap().contains("Alice"));

        // Minimal DOCX fixture
        let docx_p = td.path().join("sample.docx");
        {
            let f = std::fs::File::create(&docx_p).unwrap();
            let mut z = zip::ZipWriter::new(f);
            z.start_file("word/document.xml", SimpleFileOptions::default()).unwrap();
            z.write_all(br#"<w:document><w:body><w:p><w:r><w:t>Hello DOCX World</w:t></w:r></w:p></w:body></w:document>"#).unwrap();
            z.finish().unwrap();
        }
        let docx_res = read_document(&docx_p.to_string_lossy(), &roots, 4_000).unwrap();
        assert_eq!(docx_res["ok"], true);
        assert!(docx_res["content"].as_str().unwrap().contains("Hello DOCX World"));

        // Minimal XLSX fixture
        let xlsx_p = td.path().join("sheet.xlsx");
        {
            let f = std::fs::File::create(&xlsx_p).unwrap();
            let mut z = zip::ZipWriter::new(f);
            z.start_file("xl/sharedStrings.xml", SimpleFileOptions::default()).unwrap();
            z.write_all(br#"<sst><si><t>Product</t></si><si><t>Widget</t></si></sst>"#).unwrap();
            z.start_file("xl/worksheets/sheet1.xml", SimpleFileOptions::default()).unwrap();
            z.write_all(br#"<worksheet><sheetData><row><c t="s"><v>0</v></c></row><row><c t="s"><v>1</v></c><c><v>42</v></c></row></sheetData></worksheet>"#).unwrap();
            z.finish().unwrap();
        }
        let xlsx_res = read_document(&xlsx_p.to_string_lossy(), &roots, 4_000).unwrap();
        assert_eq!(xlsx_res["ok"], true);
        let content = xlsx_res["content"].as_str().unwrap();
        assert!(content.contains("Product"));
        assert!(content.contains("Widget | 42"));
    }
}
