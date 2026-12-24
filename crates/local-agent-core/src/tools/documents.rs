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

const MAX_DOWNLOAD_BYTES: usize = 100 * 1024 * 1024;
const MAX_DOC_FILE_BYTES: u64 = 256 * 1024 * 1024;

pub fn is_document_extension(ext: &str) -> bool {
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "pdf" | "pptx" | "docx" | "xlsx" | "csv" | "tsv" | "odt" | "ods" | "odp" | "epub" | "rtf"
    )
}

pub fn is_image_extension(ext: &str) -> bool {
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "png" | "jpg" | "jpeg" | "webp" | "gif"
    )
}

fn slide_index_from_name(name: &str) -> usize {
    let digits: String = name
        .rsplit('/')
        .next()
        .unwrap_or(name)
        .chars()
        .filter(|c| c.is_ascii_digit())
        .collect();
    digits.parse::<usize>().unwrap_or(usize::MAX)
}

fn extract_xml_text_nodes(xml: &str, text_tags: &[&[u8]], break_tags: &[&[u8]]) -> String {
    let mut reader = Reader::from_str(xml);
    let mut buf = Vec::new();
    let mut out = String::new();
    let mut in_text = false;
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => {
                let n = e.name();
                let b = n.as_ref();
                if text_tags.iter().any(|t| b == *t || b.ends_with(t)) {
                    in_text = true;
                }
            }
            Ok(Event::Text(e)) if in_text => {
                if let Ok(t) = e.unescape() {
                    out.push_str(&t);
                }
            }
            Ok(Event::End(e)) => {
                let n = e.name();
                let b = n.as_ref();
                if text_tags.iter().any(|t| b == *t || b.ends_with(t)) {
                    in_text = false;
                }
                if break_tags.iter().any(|t| b == *t || b.ends_with(t)) {
                    out.push('\n');
                }
            }
            Ok(Event::Empty(e)) => {
                let n = e.name();
                let b = n.as_ref();
                if b.ends_with(b"br") || b.ends_with(b"line-break") {
                    out.push('\n');
                } else if b.ends_with(b"tab") {
                    out.push('\t');
                }
            }
            Ok(Event::Eof) => break,
            Err(_) => break,
            _ => {}
        }
        buf.clear();
    }
    out.lines()
        .map(str::trim_end)
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_string()
}

fn extract_pptx_text(path: &Path) -> Result<(String, usize), String> {
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut archive = ZipArchive::new(file).map_err(|e| format!("Invalid PPTX zip: {e}"))?;

    let mut slide_entries: Vec<String> = (0..archive.len())
        .filter_map(|i| {
            let name = archive.by_index(i).ok()?.name().to_string();
            if name.starts_with("ppt/slides/slide") && name.ends_with(".xml") {
                Some(name)
            } else {
                None
            }
        })
        .collect();
    slide_entries.sort_by_key(|n| slide_index_from_name(n));

    let mut out = String::new();
    for (idx, sname) in slide_entries.iter().enumerate() {
        let slide_num = slide_index_from_name(sname);
        let display_num = if slide_num == usize::MAX { idx + 1 } else { slide_num };
        let mut xml = String::new();
        {
            let Ok(mut entry) = archive.by_name(sname) else {
                continue;
            };
            let _ = entry.read_to_string(&mut xml);
        }
        let slide_text = extract_xml_text_nodes(&xml, &[b":t", b"t"], &[b":p", b"p", b":tr"]);
        out.push_str(&format!("## Slide {display_num}\n"));
        if slide_text.is_empty() {
            out.push_str("(No text on slide)\n");
        } else {
            out.push_str(&slide_text);
            out.push('\n');
        }

        let notes_name = format!("ppt/notesSlides/notesSlide{display_num}.xml");
        if let Ok(mut n_entry) = archive.by_name(&notes_name) {
            let mut n_xml = String::new();
            let _ = n_entry.read_to_string(&mut n_xml);
            let notes = extract_xml_text_nodes(&n_xml, &[b":t", b"t"], &[b":p", b"p"]);
            if !notes.is_empty() {
                out.push_str("\n### Speaker Notes\n");
                out.push_str(&notes);
                out.push('\n');
            }
        }
        out.push('\n');
    }
    Ok((out.trim().to_string(), slide_entries.len()))
}

fn extract_odf_text(path: &Path) -> Result<String, String> {
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut archive = ZipArchive::new(file).map_err(|e| format!("Invalid OpenDocument zip: {e}"))?;
    let mut xml = String::new();
    archive
        .by_name("content.xml")
        .map_err(|e| format!("Missing content.xml: {e}"))?
        .read_to_string(&mut xml)
        .map_err(|e| e.to_string())?;

    let mut reader = Reader::from_str(&xml);
    let mut buf = Vec::new();
    let mut out = String::new();
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Text(e)) => {
                if let Ok(t) = e.unescape() {
                    out.push_str(&t);
                }
            }
            Ok(Event::End(e)) => {
                let n = e.name();
                let b = n.as_ref();
                if b.ends_with(b":p") || b.ends_with(b":h") || b.ends_with(b":table-row") {
                    out.push('\n');
                } else if b.ends_with(b":table-cell") {
                    out.push('\t');
                }
            }
            Ok(Event::Empty(e)) => {
                let n = e.name();
                let b = n.as_ref();
                if b.ends_with(b":s") {
                    out.push(' ');
                } else if b.ends_with(b":tab") {
                    out.push('\t');
                } else if b.ends_with(b":line-break") {
                    out.push('\n');
                }
            }
            Ok(Event::Eof) => break,
            Err(err) => return Err(format!("ODF XML error: {err}")),
            _ => {}
        }
        buf.clear();
    }
    Ok(out.trim().to_string())
}

fn extract_epub_text(path: &Path) -> Result<(String, usize), String> {
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut archive = ZipArchive::new(file).map_err(|e| format!("Invalid EPUB zip: {e}"))?;

    // Find OPF path via META-INF/container.xml
    let mut opf_path: Option<String> = None;
    if let Ok(mut cont) = archive.by_name("META-INF/container.xml") {
        let mut xml = String::new();
        let _ = cont.read_to_string(&mut xml);
        let mut reader = Reader::from_str(&xml);
        let mut buf = Vec::new();
        loop {
            match reader.read_event_into(&mut buf) {
                Ok(Event::Empty(e)) | Ok(Event::Start(e)) if e.name().as_ref().ends_with(b"rootfile") => {
                    for attr in e.attributes().flatten() {
                        if attr.key.as_ref() == b"full-path"
                            && let Ok(v) = std::str::from_utf8(&attr.value)
                        {
                            opf_path = Some(v.to_string());
                        }
                    }
                }
                Ok(Event::Eof) | Err(_) => break,
                _ => {}
            }
            buf.clear();
        }
    }

    let mut chapter_paths: Vec<String> = Vec::new();
    if let Some(opf) = opf_path {
        let base_dir = opf
            .rsplit_once('/')
            .map(|(d, _)| format!("{d}/"))
            .unwrap_or_default();
        if let Ok(mut opf_entry) = archive.by_name(&opf) {
            let mut xml = String::new();
            let _ = opf_entry.read_to_string(&mut xml);
            let mut manifest: std::collections::HashMap<String, String> = std::collections::HashMap::new();
            let mut spine_ids: Vec<String> = Vec::new();
            let mut reader = Reader::from_str(&xml);
            let mut buf = Vec::new();
            loop {
                match reader.read_event_into(&mut buf) {
                    Ok(Event::Empty(e)) | Ok(Event::Start(e)) => {
                        let name = e.name();
                        let b = name.as_ref();
                        if b == b"item" || b.ends_with(b":item") {
                            let mut id = None;
                            let mut href = None;
                            for attr in e.attributes().flatten() {
                                if attr.key.as_ref() == b"id" {
                                    id = std::str::from_utf8(&attr.value).ok().map(String::from);
                                } else if attr.key.as_ref() == b"href" {
                                    href = std::str::from_utf8(&attr.value).ok().map(String::from);
                                }
                            }
                            if let (Some(i), Some(h)) = (id, href) {
                                manifest.insert(i, format!("{base_dir}{h}"));
                            }
                        } else if b == b"itemref" || b.ends_with(b":itemref") {
                            for attr in e.attributes().flatten() {
                                if attr.key.as_ref() == b"idref"
                                    && let Ok(v) = std::str::from_utf8(&attr.value)
                                {
                                    spine_ids.push(v.to_string());
                                }
                            }
                        }
                    }
                    Ok(Event::Eof) | Err(_) => break,
                    _ => {}
                }
                buf.clear();
            }
            for sid in spine_ids {
                if let Some(href) = manifest.get(&sid) {
                    chapter_paths.push(href.clone());
                }
            }
        }
    }

    if chapter_paths.is_empty() {
        chapter_paths = (0..archive.len())
            .filter_map(|i| {
                let n = archive.by_index(i).ok()?.name().to_string();
                if n.ends_with(".xhtml") || n.ends_with(".html") || n.ends_with(".htm") {
                    Some(n)
                } else {
                    None
                }
            })
            .collect();
        chapter_paths.sort();
    }

    let mut out = String::new();
    let mut chapters_read = 0usize;
    for ch_path in &chapter_paths {
        let Ok(mut entry) = archive.by_name(ch_path) else {
            continue;
        };
        let mut html = String::new();
        if entry.read_to_string(&mut html).is_err() {
            continue;
        }
        let doc = scraper::Html::parse_document(&html);
        let text: String = doc
            .root_element()
            .text()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        if !text.is_empty() {
            chapters_read += 1;
            out.push_str(&format!("## Chapter {chapters_read}\n{text}\n\n"));
        }
    }
    Ok((out.trim().to_string(), chapters_read))
}

fn extract_rtf_text(path: &Path) -> Result<String, String> {
    let raw = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    let bytes = raw.as_bytes();
    let mut out = String::with_capacity(bytes.len() / 2);
    let mut i = 0usize;
    let mut skip_depth: Option<usize> = None;
    let mut depth = 0usize;

    while i < bytes.len() {
        match bytes[i] {
            b'{' => {
                depth += 1;
                i += 1;
                // Skip header/destination groups like {\fonttbl ...}, {\colortbl ...}, {\* ...}
                let rest = &raw[i..];
                if skip_depth.is_none()
                    && (rest.starts_with("\\*")
                        || rest.starts_with("\\fonttbl")
                        || rest.starts_with("\\colortbl")
                        || rest.starts_with("\\stylesheet")
                        || rest.starts_with("\\info")
                        || rest.starts_with("\\pict"))
                {
                    skip_depth = Some(depth);
                }
            }
            b'}' => {
                if skip_depth == Some(depth) {
                    skip_depth = None;
                }
                depth = depth.saturating_sub(1);
                i += 1;
            }
            b'\\' => {
                i += 1;
                if i >= bytes.len() {
                    break;
                }
                if skip_depth.is_some() {
                    i += 1;
                    continue;
                }
                match bytes[i] {
                    b'\\' | b'{' | b'}' => {
                        out.push(bytes[i] as char);
                        i += 1;
                    }
                    b'\'' if i + 2 < bytes.len() => {
                        if let Ok(hex) = u8::from_str_radix(&raw[i + 1..i + 3], 16) {
                            out.push(hex as char);
                        }
                        i += 3;
                    }
                    b'\n' | b'\r' => {
                        out.push('\n');
                        i += 1;
                    }
                    _ => {
                        let start = i;
                        while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
                            i += 1;
                        }
                        let word = &raw[start..i];
                        if i < bytes.len() && (bytes[i] == b'-' || bytes[i].is_ascii_digit()) {
                            i += 1;
                            while i < bytes.len() && bytes[i].is_ascii_digit() {
                                i += 1;
                            }
                        }
                        if i < bytes.len() && bytes[i] == b' ' {
                            i += 1;
                        }
                        match word {
                            "par" | "line" => out.push('\n'),
                            "tab" => out.push('\t'),
                            _ => {}
                        }
                    }
                }
            }
            b'\r' | b'\n' => i += 1,
            c => {
                if skip_depth.is_none() {
                    out.push(c as char);
                }
                i += 1;
            }
        }
    }
    Ok(out.trim().to_string())
}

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
        let mut xml = String::new();
        {
            let Ok(mut entry) = archive.by_name(sname) else {
                continue;
            };
            let _ = entry.read_to_string(&mut xml);
        }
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

/// Native Rust document text extractor for `.pdf`, `.pptx`, `.docx`, `.xlsx`, `.csv`, `.tsv`,
/// `.odt`, `.ods`, `.odp`, `.epub`, and `.rtf`, with page/char pagination for huge documents.
pub fn read_document(
    path: &str,
    roots: &[PathBuf],
    max_chars: usize,
) -> Result<Value, GuardError> {
    read_document_with_options(path, roots, max_chars, 0, None, None)
}

pub fn read_document_with_options(
    path: &str,
    roots: &[PathBuf],
    max_chars: usize,
    start_char: usize,
    page_start: Option<usize>,
    page_end: Option<usize>,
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
            Ok(raw) => {
                let pages: Vec<&str> = raw.split('\u{000C}').collect();
                let total_pages = pages.len().max(1);
                let (selected, ps, pe) = if page_start.is_some() || page_end.is_some() {
                    let s = page_start.unwrap_or(1).max(1).min(total_pages);
                    let e = page_end.unwrap_or(total_pages).max(s).min(total_pages);
                    let joined = pages[(s - 1)..e]
                        .iter()
                        .enumerate()
                        .map(|(i, pg)| format!("--- Page {} ---\n{}", s + i, pg.trim()))
                        .collect::<Vec<_>>()
                        .join("\n\n");
                    (joined, s, e)
                } else {
                    (raw, 1, total_pages)
                };
                let scanned_hint = selected.trim().chars().count() < 40 && size > 20_000;
                (
                    selected,
                    "pdf",
                    json!({
                        "total_pages": total_pages,
                        "page_start": ps,
                        "page_end": pe,
                        "possibly_scanned_image_pdf": scanned_hint,
                    }),
                )
            }
            Err(err) => {
                return Ok(json!({
                    "ok": false,
                    "error": format!("Failed to extract PDF text: {err}"),
                }));
            }
        },
        "pptx" => match extract_pptx_text(&p) {
            Ok((t, slides)) => (t, "pptx", json!({"slide_count": slides})),
            Err(err) => return Ok(json!({"ok": false, "error": err})),
        },
        "docx" => match extract_docx_text(&p) {
            Ok(t) => (t, "docx", json!({})),
            Err(err) => return Ok(json!({"ok": false, "error": err})),
        },
        "xlsx" => match extract_xlsx_text(&p) {
            Ok((t, sheets)) => (t, "xlsx", json!({"sheet_count": sheets})),
            Err(err) => return Ok(json!({"ok": false, "error": err})),
        },
        "odt" | "ods" | "odp" => match extract_odf_text(&p) {
            Ok(t) => (t, ext.as_str(), json!({})),
            Err(err) => return Ok(json!({"ok": false, "error": err})),
        },
        "epub" => match extract_epub_text(&p) {
            Ok((t, chapters)) => (t, "epub", json!({"chapter_count": chapters})),
            Err(err) => return Ok(json!({"ok": false, "error": err})),
        },
        "rtf" => match extract_rtf_text(&p) {
            Ok(t) => (t, "rtf", json!({})),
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
                "error": format!("Unsupported document extension '.{ext}'. Supported: .pdf, .pptx, .docx, .xlsx, .csv, .tsv, .odt, .ods, .odp, .epub, .rtf."),
            }));
        }
    };

    let total_chars = text.chars().count();
    let clamped_start = start_char.min(total_chars);
    let content: String = text.chars().skip(clamped_start).take(cap).collect();
    let returned_chars = content.chars().count();
    let has_more = clamped_start + returned_chars < total_chars;

    let mut out = json!({
        "ok": true,
        "path": p.to_string_lossy(),
        "format": format_label,
        "size_bytes": size,
        "start_char": clamped_start,
        "total_chars": total_chars,
        "truncated": has_more,
        "has_more": has_more,
        "meta": meta,
        "content": content,
    });
    if has_more {
        out["next_start_char"] = json!(clamped_start + returned_chars);
    }
    Ok(out)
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

        // PPTX fixture (slide + speaker notes)
        let pptx_p = td.path().join("deck.pptx");
        {
            let f = std::fs::File::create(&pptx_p).unwrap();
            let mut z = zip::ZipWriter::new(f);
            z.start_file("ppt/slides/slide1.xml", SimpleFileOptions::default()).unwrap();
            z.write_all(br#"<p:sld><a:p><a:r><a:t>Q4 Roadmap</a:t></a:r></a:p></p:sld>"#).unwrap();
            z.start_file("ppt/notesSlides/notesSlide1.xml", SimpleFileOptions::default()).unwrap();
            z.write_all(br#"<p:notes><a:p><a:r><a:t>Emphasize local privacy</a:t></a:r></a:p></p:notes>"#).unwrap();
            z.finish().unwrap();
        }
        let pptx_res = read_document(&pptx_p.to_string_lossy(), &roots, 4_000).unwrap();
        assert_eq!(pptx_res["ok"], true);
        let ptxt = pptx_res["content"].as_str().unwrap();
        assert!(ptxt.contains("Q4 Roadmap"));
        assert!(ptxt.contains("Emphasize local privacy"));

        // ODT fixture
        let odt_p = td.path().join("note.odt");
        {
            let f = std::fs::File::create(&odt_p).unwrap();
            let mut z = zip::ZipWriter::new(f);
            z.start_file("content.xml", SimpleFileOptions::default()).unwrap();
            z.write_all(br#"<office:document-content><text:p>Hello ODT World</text:p></office:document-content>"#).unwrap();
            z.finish().unwrap();
        }
        let odt_res = read_document(&odt_p.to_string_lossy(), &roots, 4_000).unwrap();
        assert_eq!(odt_res["ok"], true);
        assert!(odt_res["content"].as_str().unwrap().contains("Hello ODT World"));

        // EPUB fixture
        let epub_p = td.path().join("book.epub");
        {
            let f = std::fs::File::create(&epub_p).unwrap();
            let mut z = zip::ZipWriter::new(f);
            z.start_file("META-INF/container.xml", SimpleFileOptions::default()).unwrap();
            z.write_all(br#"<container><rootfiles><rootfile full-path="OEBPS/content.opf"/></rootfiles></container>"#).unwrap();
            z.start_file("OEBPS/content.opf", SimpleFileOptions::default()).unwrap();
            z.write_all(br#"<package><manifest><item id="c1" href="ch1.xhtml"/></manifest><spine><itemref idref="c1"/></spine></package>"#).unwrap();
            z.start_file("OEBPS/ch1.xhtml", SimpleFileOptions::default()).unwrap();
            z.write_all(br#"<html><body><h1>Chapter One</h1><p>Starlight over Neo-Veridia.</p></body></html>"#).unwrap();
            z.finish().unwrap();
        }
        let epub_res = read_document(&epub_p.to_string_lossy(), &roots, 4_000).unwrap();
        assert_eq!(epub_res["ok"], true);
        assert!(epub_res["content"].as_str().unwrap().contains("Starlight over Neo-Veridia"));

        // RTF fixture
        let rtf_p = td.path().join("memo.rtf");
        std::fs::write(&rtf_p, r"{\rtf1\ansi{\fonttbl\f0 Arial;}Hello \b Rich\b0\par Second line}").unwrap();
        let rtf_res = read_document(&rtf_p.to_string_lossy(), &roots, 4_000).unwrap();
        assert_eq!(rtf_res["ok"], true);
        assert!(rtf_res["content"].as_str().unwrap().contains("Hello Rich"));
        assert!(rtf_res["content"].as_str().unwrap().contains("Second line"));
    }
}
