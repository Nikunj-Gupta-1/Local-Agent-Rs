use axum::body::Body;
use axum::http::{header, HeaderValue, StatusCode, Uri};
use axum::response::{Html, IntoResponse, Response};
use local_agent_core::tools::guard::strip_windows_verbatim;
use std::path::{Component, Path, PathBuf};

/// Locate the compiled frontend `web/dist` directory via explicit path, env var, or relative candidates.
pub fn discover_web_dist(explicit: Option<&Path>) -> Option<PathBuf> {
    if let Some(dir) = explicit
        && dir.join("index.html").is_file()
    {
        return Some(canonical_or_raw(dir));
    }

    if let Ok(env_dir) = std::env::var("LOCAL_AGENT_WEB_DIR") {
        let p = PathBuf::from(env_dir.trim());
        if p.join("index.html").is_file() {
            return Some(canonical_or_raw(&p));
        }
    }

    let mut candidates: Vec<PathBuf> = vec![PathBuf::from("web/dist")];
    if let Ok(exe) = std::env::current_exe()
        && let Some(exe_dir) = exe.parent()
    {
        candidates.push(exe_dir.join("web"));
        candidates.push(exe_dir.join("web/dist"));
        if let Some(parent1) = exe_dir.parent() {
            candidates.push(parent1.join("web/dist"));
            if let Some(parent2) = parent1.parent() {
                candidates.push(parent2.join("web/dist"));
            }
        }
    }

    for cand in candidates {
        if cand.join("index.html").is_file() {
            return Some(canonical_or_raw(&cand));
        }
    }
    None
}

fn canonical_or_raw(p: &Path) -> PathBuf {
    std::fs::canonicalize(p)
        .map(strip_windows_verbatim)
        .unwrap_or_else(|_| p.to_path_buf())
}

/// Serve a static asset from `web_dir` safely (blocking path traversal), falling back to `index.html` for SPA routes.
pub async fn serve_web_asset(web_dir: Option<&Path>, uri: Uri) -> Response {
    let raw_path = uri.path();
    // Never serve SPA fallback for unknown API routes.
    if raw_path == "/v1" || raw_path.starts_with("/v1/") {
        return (
            StatusCode::NOT_FOUND,
            axum::Json(serde_json::json!({ "ok": false, "error": "Not found" })),
        )
            .into_response();
    }

    let Some(root) = web_dir else {
        return fallback_unbuilt_page();
    };

    let rel = raw_path.trim_start_matches('/');
    let mut candidate = root.to_path_buf();
    let mut valid_rel = true;

    if !rel.is_empty() {
        for comp in Path::new(rel).components() {
            match comp {
                Component::Normal(seg) => candidate.push(seg),
                Component::CurDir => {}
                _ => {
                    valid_rel = false;
                    break;
                }
            }
        }
    }

    let target = if valid_rel && !rel.is_empty() && candidate.is_file() {
        candidate
    } else if rel.contains('.') && !rel.ends_with(".html") {
        // Missing static asset (js/css/png/ico) -> 404 rather than index.html
        return StatusCode::NOT_FOUND.into_response();
    } else {
        root.join("index.html")
    };

    let Ok(canon_root) = std::fs::canonicalize(root).map(strip_windows_verbatim) else {
        return fallback_unbuilt_page();
    };
    let Ok(canon_target) = std::fs::canonicalize(&target).map(strip_windows_verbatim) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if !canon_target.starts_with(&canon_root) {
        return StatusCode::FORBIDDEN.into_response();
    }

    match tokio::fs::read(&canon_target).await {
        Ok(bytes) => {
            let mime = mime_for_path(&canon_target);
            let cache_val = if raw_path.starts_with("/assets/") {
                "public, max-age=31536000, immutable"
            } else {
                "no-cache"
            };
            let mut resp = Response::new(Body::from(bytes));
            resp.headers_mut()
                .insert(header::CONTENT_TYPE, HeaderValue::from_static(mime));
            resp.headers_mut()
                .insert(header::CACHE_CONTROL, HeaderValue::from_static(cache_val));
            resp
        }
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

fn mime_for_path(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("html") => "text/html; charset=utf-8",
        Some("js") | Some("mjs") => "application/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("json") => "application/json; charset=utf-8",
        Some("webmanifest") => "application/manifest+json; charset=utf-8",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("jpg") | Some("jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("ico") => "image/x-icon",
        Some("woff2") => "font/woff2",
        Some("woff") => "font/woff",
        Some("ttf") => "font/ttf",
        Some("txt") => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

fn fallback_unbuilt_page() -> Response {
    let mut resp = Html(
        r#"<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1" />
  <title>Local-Agent-Rs Daemon</title>
  <style>
    body { font-family: system-ui, -apple-system, sans-serif; background: #0b0f17; color: #e2e8f0; display: grid; place-items: center; min-height: 100vh; margin: 0; padding: 1.5rem; }
    .card { max-width: 520px; background: #131a26; border: 1px solid #243044; border-radius: 14px; padding: 1.75rem; }
    code { background: #1e293b; padding: 2px 6px; border-radius: 6px; font-size: 0.9em; }
  </style>
</head>
<body>
  <div class="card">
    <h1 style="margin-top:0">Local-Agent-Rs Daemon Running</h1>
    <p>The authenticated <code>/v1/*</code> API and UTF-8 SSE server is online, but the built Web GUI directory (<code>web/dist</code>) was not found.</p>
    <p>Build the frontend with <code>cd web &amp;&amp; npm install &amp;&amp; npm run build</code> and restart with <code>--serve</code>.</p>
  </div>
</body>
</html>"#,
    )
    .into_response();
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/html; charset=utf-8"),
    );
    resp
}
