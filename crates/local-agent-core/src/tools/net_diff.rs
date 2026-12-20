use crate::tools::guard::{guard_path, GuardError};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use serde_json::{json, Value};
use similar::TextDiff;
use std::collections::BTreeMap;
use std::net::IpAddr;
use std::path::PathBuf;
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;
use url::Url;

const MAX_HTTP_RESPONSE_BYTES: usize = 256 * 1024;
const MAX_DIFF_CHARS: usize = 12_000;

fn is_blocked_metadata_host(url: &Url) -> bool {
    let Some(host) = url.host_str() else {
        return true;
    };
    let low = host.to_ascii_lowercase();
    if low == "metadata.google.internal" || low == "metadata.goog" {
        return true;
    }
    if let Ok(ip) = low.parse::<IpAddr>() {
        return match ip {
            IpAddr::V4(v4) => v4.octets()[0] == 169 && v4.octets()[1] == 254,
            IpAddr::V6(v6) => (v6.segments()[0] & 0xffc0) == 0xfe80,
        };
    }
    false
}

/// Clean HTTP client tool for testing local dev servers (localhost allowed) and REST APIs.
#[allow(clippy::too_many_arguments)]
pub async fn http_request(
    method: &str,
    url_str: &str,
    headers: Option<&BTreeMap<String, String>>,
    body: Option<&str>,
    timeout_secs: u64,
    max_body_chars: usize,
    cancel: CancellationToken,
) -> Value {
    let parsed = match Url::parse(url_str.trim()) {
        Ok(u) if matches!(u.scheme(), "http" | "https") => u,
        Ok(u) => {
            return json!({
                "ok": false,
                "error": format!("Unsupported URL scheme '{}'; only http and https are allowed.", u.scheme()),
            });
        }
        Err(err) => return json!({"ok": false, "error": format!("Invalid URL: {err}")}),
    };

    if is_blocked_metadata_host(&parsed) {
        return json!({
            "ok": false,
            "error": "Requests to cloud link-local metadata endpoints are blocked.",
        });
    }

    let req_method = match method.trim().to_ascii_uppercase().as_str() {
        "" | "GET" => reqwest::Method::GET,
        "POST" => reqwest::Method::POST,
        "PUT" => reqwest::Method::PUT,
        "PATCH" => reqwest::Method::PATCH,
        "DELETE" => reqwest::Method::DELETE,
        "HEAD" => reqwest::Method::HEAD,
        "OPTIONS" => reqwest::Method::OPTIONS,
        other => {
            return json!({"ok": false, "error": format!("Unsupported HTTP method: {other}")});
        }
    };

    let client = match reqwest::Client::builder()
        .timeout(Duration::from_secs(timeout_secs.clamp(2, 60)))
        .user_agent("LocalAgent/1.6")
        .build()
    {
        Ok(c) => c,
        Err(err) => return json!({"ok": false, "error": err.to_string()}),
    };

    let mut hdrs = HeaderMap::new();
    if let Some(map) = headers {
        for (k, v) in map {
            if let (Ok(name), Ok(val)) = (
                HeaderName::from_bytes(k.trim().as_bytes()),
                HeaderValue::from_str(v.trim()),
            ) {
                hdrs.insert(name, val);
            }
        }
    }

    let mut builder = client.request(req_method.clone(), parsed.clone()).headers(hdrs);
    if let Some(b) = body
        && !b.is_empty()
    {
        if !headers
            .map(|h| h.keys().any(|k| k.eq_ignore_ascii_case("content-type")))
            .unwrap_or(false)
            && (b.trim_start().starts_with('{') || b.trim_start().starts_with('['))
        {
            builder = builder.header("content-type", "application/json");
        }
        builder = builder.body(b.to_string());
    }

    let start = Instant::now();
    let resp = tokio::select! {
        biased;
        _ = cancel.cancelled() => {
            return json!({"ok": false, "cancelled": true, "error": "HTTP request cancelled."});
        }
        r = builder.send() => r,
    };

    match resp {
        Ok(r) => {
            let status = r.status().as_u16();
            let ok = r.status().is_success();
            let resp_headers: BTreeMap<String, String> = r
                .headers()
                .iter()
                .take(25)
                .map(|(k, v)| (k.to_string(), v.to_str().unwrap_or("<binary>").to_string()))
                .collect();
            let bytes = match r.bytes().await {
                Ok(b) => b,
                Err(err) => {
                    return json!({
                        "ok": false,
                        "status": status,
                        "error": format!("Failed reading response body: {err}"),
                    });
                }
            };
            let capped = &bytes[..bytes.len().min(MAX_HTTP_RESPONSE_BYTES)];
            let full_str = String::from_utf8_lossy(capped);
            let char_cap = max_body_chars.clamp(500, 20_000);
            let truncated = bytes.len() > MAX_HTTP_RESPONSE_BYTES || full_str.chars().count() > char_cap;
            let body_out: String = full_str.chars().take(char_cap).collect();

            json!({
                "ok": ok,
                "method": req_method.as_str(),
                "url": parsed.as_str(),
                "status": status,
                "latency_ms": start.elapsed().as_millis() as u64,
                "headers": resp_headers,
                "body": body_out,
                "truncated": truncated,
            })
        }
        Err(err) => json!({
            "ok": false,
            "method": req_method.as_str(),
            "url": parsed.as_str(),
            "latency_ms": start.elapsed().as_millis() as u64,
            "error": err.to_string(),
        }),
    }
}

/// Generate a compact unified diff between two guarded workspace files.
pub fn diff_files(path_a: &str, path_b: &str, roots: &[PathBuf]) -> Result<Value, GuardError> {
    let pa = guard_path(path_a, roots)?;
    let pb = guard_path(path_b, roots)?;
    if !pa.is_file() {
        return Ok(json!({"ok": false, "error": format!("Not a file: {path_a}")}));
    }
    if !pb.is_file() {
        return Ok(json!({"ok": false, "error": format!("Not a file: {path_b}")}));
    }
    let a = match std::fs::read_to_string(&pa) {
        Ok(t) => t,
        Err(err) => return Ok(json!({"ok": false, "error": format!("Cannot read {path_a}: {err}")})),
    };
    let b = match std::fs::read_to_string(&pb) {
        Ok(t) => t,
        Err(err) => return Ok(json!({"ok": false, "error": format!("Cannot read {path_b}: {err}")})),
    };

    let diff = TextDiff::from_lines(&a, &b);
    let unified = diff
        .unified_diff()
        .context_radius(3)
        .header(&pa.to_string_lossy(), &pb.to_string_lossy())
        .to_string();
    let identical = unified.trim().is_empty();
    let truncated = unified.chars().count() > MAX_DIFF_CHARS;
    let out: String = unified.chars().take(MAX_DIFF_CHARS).collect();

    Ok(json!({
        "ok": true,
        "identical": identical,
        "path_a": pa.to_string_lossy(),
        "path_b": pb.to_string_lossy(),
        "diff": out,
        "truncated": truncated,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computes_unified_diff_between_files() {
        let td = tempfile::tempdir().unwrap();
        let a = td.path().join("a.txt");
        let b = td.path().join("b.txt");
        std::fs::write(&a, "alpha\nbeta\ngamma\n").unwrap();
        std::fs::write(&b, "alpha\nBETA\ngamma\ndelta\n").unwrap();
        let roots = vec![td.path().to_path_buf()];

        let res = diff_files(&a.to_string_lossy(), &b.to_string_lossy(), &roots).unwrap();
        assert_eq!(res["ok"], true);
        assert_eq!(res["identical"], false);
        let d = res["diff"].as_str().unwrap();
        assert!(d.contains("-beta"));
        assert!(d.contains("+BETA"));
        assert!(d.contains("+delta"));
    }
}
