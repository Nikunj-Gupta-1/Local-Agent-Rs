use crate::config::{WebConfig, DEFAULT_GEMINI_URL};
use crate::types::WebSearchBackend;
use futures_util::StreamExt;
use reqwest::header::{HeaderMap, HeaderValue, ACCEPT, CONTENT_TYPE, USER_AGENT};
use scraper::{Html, Selector};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::net::IpAddr;
use std::path::Path;
use std::sync::LazyLock;
use std::time::{Duration, Instant};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;
use url::Url;

const BROWSER_UA: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
const MAX_FETCH_BYTES: usize = 2 * 1024 * 1024;
const MAX_REDIRECTS: usize = 5;

static DDG_LAST_CALL: LazyLock<Mutex<Option<Instant>>> = LazyLock::new(|| Mutex::new(None));

fn build_web_client(timeout_secs: u64, follow_redirects: bool) -> reqwest::Client {
    let mut b = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(timeout_secs.clamp(5, 60)))
        .user_agent(BROWSER_UA);
    if !follow_redirects {
        b = b.redirect(reqwest::redirect::Policy::none());
    }
    b.build().expect("web reqwest client builds")
}

pub fn is_private_or_local_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_broadcast()
                || v4.is_multicast()
                || o[0] == 0 // 0.0.0.0/8 ("this network", routes to loopback on Unix)
                || (o[0] == 100 && (o[1] & 0b1100_0000) == 64) // CGNAT / Tailscale 100.64.0.0/10
                || (o[0] == 192 && o[1] == 0 && o[2] == 0) // 192.0.0.0/24 IETF protocol assignments
                || (o[0] == 198 && (o[1] == 18 || o[1] == 19)) // 198.18.0.0/15 benchmarking
                || o[0] >= 240 // 240.0.0.0/4 reserved
        }
        IpAddr::V6(v6) => {
            let seg = v6.segments();
            let nat64_v4 = if seg[0] == 0x0064 && seg[1] == 0xff9b && seg[2] == 0 && seg[3] == 0 && seg[4] == 0 && seg[5] == 0 {
                Some(std::net::Ipv4Addr::new(
                    (seg[6] >> 8) as u8,
                    (seg[6] & 0xff) as u8,
                    (seg[7] >> 8) as u8,
                    (seg[7] & 0xff) as u8,
                ))
            } else {
                None
            };
            let v4_translated = if seg[0] == 0 && seg[1] == 0 && seg[2] == 0 && seg[3] == 0 && seg[4] == 0xffff && seg[5] == 0 {
                Some(std::net::Ipv4Addr::new(
                    (seg[6] >> 8) as u8,
                    (seg[6] & 0xff) as u8,
                    (seg[7] >> 8) as u8,
                    (seg[7] & 0xff) as u8,
                ))
            } else {
                None
            };
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || ((seg[0] & 0xfe00) == 0xfc00) // Unique local fc00::/7
                || ((seg[0] & 0xffc0) == 0xfe80) // Link-local fe80::/10
                || ((seg[0] & 0xffc0) == 0xfec0) // Deprecated site-local fec0::/10
                || v6.to_ipv4_mapped().is_some_and(|v4| is_private_or_local_ip(IpAddr::V4(v4)))
                || v6.to_ipv4().is_some_and(|v4| is_private_or_local_ip(IpAddr::V4(v4)))
                || nat64_v4.is_some_and(|v4| is_private_or_local_ip(IpAddr::V4(v4)))
                || v4_translated.is_some_and(|v4| is_private_or_local_ip(IpAddr::V4(v4)))
        }
    }
}

/// Validate scheme (`http`/`https`) and DNS-resolved IP addresses to prevent SSRF attacks
/// (including `302 -> 127.0.0.1` redirect chains and DNS rebinding TOCTOU).
/// Returns `(parsed_url, pinned_socket_addrs)` so the HTTP client connects ONLY to validated IPs.
pub async fn validate_fetch_url(
    raw: &str,
    allow_private_ips: bool,
) -> Result<(Url, Vec<std::net::SocketAddr>), String> {
    let parsed = Url::parse(raw.trim()).map_err(|e| format!("Invalid URL '{raw}': {e}"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(format!(
            "Blocked URL scheme '{}': only http:// and https:// are permitted.",
            parsed.scheme()
        ));
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| "URL is missing a host.".to_string())?;
    let port = parsed.port_or_known_default().unwrap_or(80);
    if !allow_private_ips {
        let low = host.trim_end_matches('.').to_ascii_lowercase();
        if low == "localhost" || low.ends_with(".localhost") || low.ends_with(".local") {
            return Err(format!("Blocked local/private host '{host}' (SSRF protection)."));
        }
        if let Ok(ip) = host.trim_matches(&['[', ']'][..]).parse::<IpAddr>() {
            if is_private_or_local_ip(ip) {
                return Err(format!("Blocked private/loopback IP '{ip}' (SSRF protection)."));
            }
            return Ok((parsed, vec![std::net::SocketAddr::new(ip, port)]));
        }
        let addrs: Vec<std::net::SocketAddr> = tokio::net::lookup_host((host, port))
            .await
            .map_err(|e| format!("DNS resolution failed for '{host}': {e}"))?
            .collect();
        if addrs.is_empty() {
            return Err(format!("No IP addresses resolved for '{host}'."));
        }
        for addr in &addrs {
            if is_private_or_local_ip(addr.ip()) {
                return Err(format!(
                    "Blocked host '{host}' resolving to private/loopback IP {} (SSRF protection).",
                    addr.ip()
                ));
            }
        }
        return Ok((parsed, addrs));
    }
    Ok((parsed, Vec::new()))
}

/// Unwrap DuckDuckGo's `//duckduckgo.com/l/?uddg=<percent-encoded-url>` redirect wrapper.
pub fn unwrap_ddg_href(raw_href: &str) -> String {
    let trimmed = raw_href.trim();
    let full = if trimmed.starts_with("//") {
        format!("https:{trimmed}")
    } else if trimmed.starts_with('/') {
        format!("https://duckduckgo.com{trimmed}")
    } else {
        trimmed.to_string()
    };
    if let Ok(parsed) = Url::parse(&full) {
        for (k, v) in parsed.query_pairs() {
            if k == "uddg" && !v.trim().is_empty() {
                return v.into_owned();
            }
        }
    }
    full
}

/// Parse DuckDuckGo HTML endpoint results cleanly with `scraper`.
pub fn parse_ddg_html(html: &str, max_results: usize) -> Vec<Value> {
    let doc = Html::parse_document(html);
    let result_sel = Selector::parse("div.result, div.results_links").unwrap();
    let link_sel = Selector::parse("a.result__a").unwrap();
    let snippet_sel = Selector::parse("a.result__snippet, div.result__snippet").unwrap();

    let mut out = Vec::new();
    let mut seen_urls = HashSet::new();

    for node in doc.select(&result_sel) {
        let Some(a) = node.select(&link_sel).next() else {
            continue;
        };
        let title: String = a
            .text()
            .collect::<Vec<_>>()
            .join(" ")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        let Some(raw_href) = a.value().attr("href") else {
            continue;
        };
        let url = unwrap_ddg_href(raw_href);
        if title.is_empty() || !url.starts_with("http") || !seen_urls.insert(url.clone()) {
            continue;
        }
        let snippet = node
            .select(&snippet_sel)
            .next()
            .map(|el| {
                el.text()
                    .collect::<Vec<_>>()
                    .join(" ")
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .unwrap_or_default();

        out.push(json!({
            "title": title,
            "url": url,
            "snippet": snippet,
        }));
        if out.len() >= max_results {
            break;
        }
    }
    out
}

/// Parse DuckDuckGo Lite endpoint table results as automatic fallback.
pub fn parse_ddg_lite(html: &str, max_results: usize) -> Vec<Value> {
    let doc = Html::parse_document(html);
    let link_sel = Selector::parse("a.result-link").unwrap();
    let snippet_sel = Selector::parse("td.result-snippet").unwrap();

    let links: Vec<(String, String)> = doc
        .select(&link_sel)
        .filter_map(|a| {
            let title = a
                .text()
                .collect::<Vec<_>>()
                .join(" ")
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            let href = a.value().attr("href")?;
            let url = unwrap_ddg_href(href);
            if title.is_empty() || !url.starts_with("http") {
                None
            } else {
                Some((title, url))
            }
        })
        .collect();

    let snippets: Vec<String> = doc
        .select(&snippet_sel)
        .map(|td| {
            td.text()
                .collect::<Vec<_>>()
                .join(" ")
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect();

    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for (idx, (title, url)) in links.into_iter().enumerate() {
        if !seen.insert(url.clone()) {
            continue;
        }
        let snippet = snippets.get(idx).cloned().unwrap_or_default();
        out.push(json!({
            "title": title,
            "url": url,
            "snippet": snippet,
        }));
        if out.len() >= max_results {
            break;
        }
    }
    out
}

/// Parse SearXNG / RustXNG JSON response (`/search?format=json`).
pub fn parse_searxng_json(body: &Value, max_results: usize) -> Vec<Value> {
    let mut out = Vec::new();
    let Some(arr) = body.get("results").and_then(Value::as_array) else {
        return out;
    };
    let mut seen = HashSet::new();
    for item in arr {
        let title = item
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let url = item.get("url").and_then(Value::as_str).unwrap_or("").trim();
        if title.is_empty() || url.is_empty() || !seen.insert(url.to_string()) {
            continue;
        }
        let snippet = item
            .get("content")
            .or_else(|| item.get("snippet"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let engine = item
            .get("engine")
            .and_then(Value::as_str)
            .unwrap_or("");
        let mut entry = json!({
            "title": title,
            "url": url,
            "snippet": snippet,
        });
        if !engine.is_empty() {
            entry["engine"] = json!(engine);
        }
        out.push(entry);
        if out.len() >= max_results {
            break;
        }
    }
    out
}

/// Extract grounded answer + verified citations from Gemini Google Search Grounding response.
pub fn parse_gemini_grounding(body: &Value, max_results: usize) -> (String, Vec<Value>) {
    let cand0 = body
        .get("candidates")
        .and_then(Value::as_array)
        .and_then(|c| c.first());

    let answer = cand0
        .and_then(|c| c.get("content"))
        .and_then(|c| c.get("parts"))
        .and_then(Value::as_array)
        .map(|parts| {
            parts
                .iter()
                .filter(|p| !p.get("thought").and_then(Value::as_bool).unwrap_or(false))
                .filter_map(|p| p.get("text").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join("")
        })
        .unwrap_or_default()
        .trim()
        .to_string();

    // Map groundingSupports text segments back onto each groundingChunk index so citations
    // carry real grounded snippets instead of empty strings.
    let mut chunk_snippets: std::collections::HashMap<usize, Vec<String>> =
        std::collections::HashMap::new();
    if let Some(supports) = cand0
        .and_then(|c| c.get("groundingMetadata"))
        .and_then(|gm| gm.get("groundingSupports"))
        .and_then(Value::as_array)
    {
        for sup in supports {
            let seg_text = sup
                .get("segment")
                .and_then(|s| s.get("text"))
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            if seg_text.is_empty() {
                continue;
            }
            if let Some(indices) = sup.get("groundingChunkIndices").and_then(Value::as_array) {
                for idx_val in indices {
                    if let Some(idx) = idx_val.as_u64().map(|v| v as usize) {
                        let list = chunk_snippets.entry(idx).or_default();
                        if list.len() < 2 {
                            list.push(seg_text.to_string());
                        }
                    }
                }
            }
        }
    }

    let mut results = Vec::new();
    let mut seen = HashSet::new();
    if let Some(chunks) = cand0
        .and_then(|c| c.get("groundingMetadata"))
        .and_then(|gm| gm.get("groundingChunks"))
        .and_then(Value::as_array)
    {
        for (idx, ch) in chunks.iter().enumerate() {
            if let Some(web) = ch.get("web") {
                let url = web.get("uri").and_then(Value::as_str).unwrap_or("").trim();
                let title = web
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or(url)
                    .trim();
                if !url.is_empty() && seen.insert(url.to_string()) {
                    let snippet = chunk_snippets
                        .get(&idx)
                        .map(|parts| parts.join(" … "))
                        .unwrap_or_default();
                    results.push(json!({
                        "title": title,
                        "url": url,
                        "snippet": snippet,
                    }));
                    if results.len() >= max_results {
                        break;
                    }
                }
            }
        }
    }

    (answer, results)
}

async fn search_duckduckgo(
    query: &str,
    max_results: usize,
    timeout_secs: u64,
    cancel: &CancellationToken,
) -> Value {
    // Polite spacing to avoid burst rate limits on DuckDuckGo
    {
        let mut last = DDG_LAST_CALL.lock().await;
        if let Some(prev) = *last {
            let elapsed = prev.elapsed();
            if elapsed < Duration::from_millis(1500) {
                let wait = Duration::from_millis(1500) - elapsed;
                tokio::select! {
                    _ = cancel.cancelled() => {
                        return json!({"ok": false, "cancelled": true, "error": "Web search cancelled."});
                    }
                    _ = tokio::time::sleep(wait) => {}
                }
            }
        }
        *last = Some(Instant::now());
    }

    let client = build_web_client(timeout_secs, true);

    // 1. Primary: html.duckduckgo.com via form POST + browser Referer/Origin (less prone to HTTP 202)
    let res1 = tokio::select! {
        _ = cancel.cancelled() => return json!({"ok": false, "cancelled": true, "error": "Web search cancelled."}),
        r = client
            .post("https://html.duckduckgo.com/html/")
            .header(ACCEPT, "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8")
            .header("Accept-Language", "en-US,en;q=0.9")
            .header("Origin", "https://html.duckduckgo.com")
            .header("Referer", "https://html.duckduckgo.com/")
            .form(&[("q", query), ("b", ""), ("kl", "")])
            .send() => r,
    };

    if let Ok(resp) = res1
        && resp.status().is_success()
        && resp.status().as_u16() != 202
        && let Ok(body) = resp.text().await
    {
        let results = parse_ddg_html(&body, max_results);
        if !results.is_empty() {
            return json!({
                "ok": true,
                "backend": "duck_duck_go",
                "query": query,
                "count": results.len(),
                "results": results,
            });
        }
    }

    // 2. Automatic fallback: lite.duckduckgo.com
    let mut lite_url = Url::parse("https://lite.duckduckgo.com/lite/").expect("valid ddg lite url");
    lite_url.query_pairs_mut().append_pair("q", query);
    let res2 = tokio::select! {
        _ = cancel.cancelled() => return json!({"ok": false, "cancelled": true, "error": "Web search cancelled."}),
        r = client.get(lite_url).header(ACCEPT, "text/html").send() => r,
    };

    match res2 {
        Ok(resp) if resp.status().is_success() && resp.status().as_u16() != 202 => {
            let body = resp.text().await.unwrap_or_default();
            let results = parse_ddg_lite(&body, max_results);
            if !results.is_empty() {
                return json!({
                    "ok": true,
                    "backend": "duck_duck_go_lite",
                    "query": query,
                    "count": results.len(),
                    "results": results,
                });
            }
            json!({
                "ok": false,
                "backend": "duck_duck_go",
                "query": query,
                "error": "DuckDuckGo returned no parseable results (possible anti-bot challenge or rare query). Tip: switch Web Search backend in Settings to Gemini Google Grounding or SearXNG/RustXNG.",
            })
        }
        Ok(resp) => json!({
            "ok": false,
            "backend": "duck_duck_go",
            "query": query,
            "error": format!("DuckDuckGo rate-limited or challenged (HTTP {}). Tip: switch Web Search backend in Settings to Gemini Google Grounding or SearXNG/RustXNG.", resp.status().as_u16()),
        }),
        Err(err) => json!({
            "ok": false,
            "backend": "duck_duck_go",
            "query": query,
            "error": format!("DuckDuckGo network error: {err}"),
        }),
    }
}

async fn search_searxng(
    query: &str,
    max_results: usize,
    base_url: &str,
    timeout_secs: u64,
    cancel: &CancellationToken,
) -> Value {
    let base = base_url.trim().trim_end_matches('/');
    let endpoint = format!("{base}/search");
    let Ok(mut url) = Url::parse(&endpoint) else {
        return json!({"ok": false, "backend": "searxng", "error": format!("Invalid SearXNG URL: {base_url}")});
    };
    url.query_pairs_mut()
        .append_pair("q", query)
        .append_pair("format", "json");

    let client = build_web_client(timeout_secs, true);
    let resp = tokio::select! {
        _ = cancel.cancelled() => return json!({"ok": false, "cancelled": true, "error": "Web search cancelled."}),
        r = client.get(url).header(ACCEPT, "application/json").send() => r,
    };

    match resp {
        Ok(r) if r.status().is_success() => match r.json::<Value>().await {
            Ok(val) => {
                let results = parse_searxng_json(&val, max_results);
                json!({
                    "ok": true,
                    "backend": "searxng",
                    "query": query,
                    "count": results.len(),
                    "results": results,
                })
            }
            Err(err) => json!({
                "ok": false,
                "backend": "searxng",
                "error": format!("Invalid JSON from SearXNG/RustXNG (ensure JSON format is enabled): {err}"),
            }),
        },
        Ok(r) => json!({
            "ok": false,
            "backend": "searxng",
            "error": format!("SearXNG/RustXNG HTTP {} at {base}", r.status().as_u16()),
        }),
        Err(err) => json!({
            "ok": false,
            "backend": "searxng",
            "error": format!("Cannot reach SearXNG/RustXNG at {base} (SearXNG is a separate self-hosted server that must be running on that port, or switch Web Search backend in Settings to Gemini Google Grounding / DuckDuckGo): {err}"),
        }),
    }
}

async fn search_gemini_grounding(
    query: &str,
    max_results: usize,
    model_name: &str,
    gemini_api_key: &str,
    base_url_override: Option<&str>,
    timeout_secs: u64,
    cancel: &CancellationToken,
) -> Value {
    let key = gemini_api_key.trim();
    if key.is_empty() {
        return json!({
            "ok": false,
            "backend": "gemini_grounding",
            "error": "Gemini API key is not configured. Save your Gemini key in Settings or switch Web Search backend to DuckDuckGo.",
        });
    }
    let model = if model_name.trim().is_empty()
        || model_name.trim().eq_ignore_ascii_case("gemini-2.5-flash")
    {
        "gemini-3.5-flash-lite"
    } else {
        model_name.trim()
    };
    let base = base_url_override.unwrap_or(DEFAULT_GEMINI_URL).trim_end_matches('/');
    let endpoint = format!("{base}/models/{model}:generateContent");

    let mut headers = HeaderMap::new();
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    if let Ok(val) = HeaderValue::from_str(key) {
        headers.insert("x-goog-api-key", val);
    }

    let today = chrono::Local::now().format("%Y-%m-%d").to_string();
    let payload = json!({
        "contents": [{
            "role": "user",
            "parts": [{
                "text": format!(
                    "Today's date is {today}. Search the web and provide a detailed, factual, up-to-date summary with specific dates, version numbers, and key details answering: {query}"
                )
            }]
        }],
        "tools": [{ "google_search": {} }],
        "generationConfig": {
            "temperature": 0.1,
            "maxOutputTokens": 2048
        }
    });

    let client = build_web_client(timeout_secs.max(25), true);
    let resp = tokio::select! {
        _ = cancel.cancelled() => return json!({"ok": false, "cancelled": true, "error": "Web search cancelled."}),
        r = client.post(&endpoint).headers(headers).json(&payload).send() => r,
    };

    match resp {
        Ok(r) if r.status().is_success() => match r.json::<Value>().await {
            Ok(body) => {
                let (answer, results) = parse_gemini_grounding(&body, max_results);
                json!({
                    "ok": true,
                    "backend": "gemini_grounding",
                    "model": model,
                    "query": query,
                    "answer": answer,
                    "count": results.len(),
                    "results": results,
                })
            }
            Err(err) => json!({
                "ok": false,
                "backend": "gemini_grounding",
                "error": format!("Failed to parse Gemini Grounding response: {err}"),
            }),
        },
        Ok(r) => {
            let status = r.status().as_u16();
            let detail = r.text().await.unwrap_or_default();
            json!({
                "ok": false,
                "backend": "gemini_grounding",
                "error": format!("Gemini Grounding HTTP {status}: {}", detail.trim().chars().take(240).collect::<String>()),
            })
        }
        Err(err) => json!({
            "ok": false,
            "backend": "gemini_grounding",
            "error": format!("Gemini Grounding request failed: {err}"),
        }),
    }
}

/// Stage 1: Fast pre-indexed web search returning compact snippets/citations (no full-page scraping).
pub async fn web_search(
    query: &str,
    max_results_override: Option<usize>,
    cfg: &WebConfig,
    gemini_api_key: &str,
    cancel: &CancellationToken,
) -> Value {
    if !cfg.enabled {
        return json!({
            "ok": false,
            "error": "Web search is currently disabled. Enable the Web toggle in toolbar or Settings.",
        });
    }
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return json!({"ok": false, "error": "Search query cannot be empty."});
    }
    let max_results = max_results_override
        .unwrap_or(cfg.max_results)
        .clamp(1, 12);

    match cfg.backend {
        WebSearchBackend::DuckDuckGo => {
            let ddg_res = search_duckduckgo(trimmed, max_results, cfg.fetch_timeout_secs, cancel).await;
            // If DuckDuckGo is rate-limited/challenged and a Gemini API key is configured,
            // fall back automatically to Gemini Google Grounding so research never stalls.
            if ddg_res.get("ok").and_then(Value::as_bool) != Some(true)
                && ddg_res.get("cancelled").and_then(Value::as_bool) != Some(true)
                && !gemini_api_key.trim().is_empty()
            {
                let mut fb = search_gemini_grounding(
                    trimmed,
                    max_results,
                    &cfg.gemini_grounding_model,
                    gemini_api_key,
                    None,
                    cfg.fetch_timeout_secs,
                    cancel,
                )
                .await;
                if fb.get("ok").and_then(Value::as_bool) == Some(true) {
                    if let Some(obj) = fb.as_object_mut() {
                        obj.insert("fallback_from".to_string(), json!("duck_duck_go"));
                    }
                    return fb;
                }
            }
            ddg_res
        }
        WebSearchBackend::Searxng => {
            search_searxng(
                trimmed,
                max_results,
                &cfg.searxng_url,
                cfg.fetch_timeout_secs,
                cancel,
            )
            .await
        }
        WebSearchBackend::GeminiGrounding => {
            search_gemini_grounding(
                trimmed,
                max_results,
                &cfg.gemini_grounding_model,
                gemini_api_key,
                None,
                cfg.fetch_timeout_secs,
                cancel,
            )
            .await
        }
    }
}

/// Strip boilerplate HTML tags and convert main article/body to crisp Markdown locally in Rust.
pub fn html_to_clean_markdown(raw_html: &str) -> (String, String) {
    let doc = Html::parse_document(raw_html);
    let title = Selector::parse("title")
        .ok()
        .and_then(|sel| doc.select(&sel).next())
        .map(|el| {
            el.text()
                .collect::<Vec<_>>()
                .join(" ")
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
        })
        .unwrap_or_default();

    // Prefer <article> or <main> when substantial to cut sidebar/nav noise early
    let target_html = ["article", "main", "body"]
        .iter()
        .filter_map(|tag| Selector::parse(tag).ok())
        .find_map(|sel| {
            doc.select(&sel)
                .map(|el| el.inner_html())
                .find(|h| h.len() > 400)
        })
        .unwrap_or_else(|| raw_html.to_string());

    let converter = htmd::HtmlToMarkdown::builder()
        .skip_tags(vec![
            "script", "style", "noscript", "svg", "nav", "footer", "aside", "form", "iframe",
            "button", "input", "select",
        ])
        .build();
    let md = converter.convert(&target_html).unwrap_or(target_html);

    // Collapse excessive empty lines cleanly
    let mut cleaned = Vec::new();
    let mut blank_run = 0usize;
    for line in md.lines() {
        let trimmed = line.trim_end();
        if trimmed.trim().is_empty() {
            blank_run += 1;
            if blank_run <= 2 {
                cleaned.push("");
            }
        } else {
            blank_run = 0;
            cleaned.push(trimmed);
        }
    }
    (title, cleaned.join("\n").trim().to_string())
}

/// Rank paragraph chunks against `focus_query` so only high-signal excerpts enter local model context.
pub fn filter_markdown_by_focus(markdown: &str, focus_query: &str, max_chars: usize) -> String {
    if markdown.chars().count() <= max_chars {
        return markdown.to_string();
    }
    let terms: Vec<String> = focus_query
        .split(|c: char| !c.is_alphanumeric())
        .map(|s| s.to_ascii_lowercase())
        .filter(|s| s.len() >= 3)
        .collect();
    if terms.is_empty() {
        return markdown.chars().take(max_chars).collect();
    }

    let chunks: Vec<&str> = markdown
        .split("\n\n")
        .map(str::trim)
        .filter(|c| !c.is_empty())
        .collect();
    if chunks.len() <= 1 {
        return markdown.chars().take(max_chars).collect();
    }

    let mut scored: Vec<(usize, usize, &str)> = chunks
        .iter()
        .enumerate()
        .map(|(idx, chunk)| {
            let low = chunk.to_ascii_lowercase();
            let mut score = 0usize;
            for t in &terms {
                if low.contains(t.as_str()) {
                    score += 3;
                    score += low.matches(t.as_str()).count().min(4);
                }
            }
            // Slight boost for opening paragraph/title context
            if idx == 0 {
                score += 1;
            }
            (idx, score, *chunk)
        })
        .collect();

    scored.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

    let mut picked: Vec<(usize, &str)> = Vec::new();
    let mut used = 0usize;
    for (idx, score, chunk) in scored {
        if score == 0 && !picked.is_empty() {
            break;
        }
        let len = chunk.chars().count() + 2;
        if used + len > max_chars && !picked.is_empty() {
            continue;
        }
        picked.push((idx, chunk));
        used += len;
        if used >= max_chars {
            break;
        }
    }
    // Restore original document order for readability
    picked.sort_by_key(|(idx, _)| *idx);
    let joined = picked
        .into_iter()
        .map(|(_, c)| c)
        .collect::<Vec<_>>()
        .join("\n\n");
    if joined.chars().count() > max_chars {
        joined.chars().take(max_chars).collect()
    } else {
        joined
    }
}

/// Stage 2: Targeted local pure-Rust URL reader with redirect-safe SSRF protection,
/// HTML-to-Markdown cleanup, query-focused chunk filtering, and disk offloading.
pub async fn fetch_url(
    raw_url: &str,
    focus_query: Option<&str>,
    max_chars_override: Option<usize>,
    cfg: &WebConfig,
    offload_dir: Option<&Path>,
    cancel: &CancellationToken,
) -> Value {
    if !cfg.enabled {
        return json!({
            "ok": false,
            "error": "Web access is currently disabled. Enable the Web toggle in toolbar or Settings.",
        });
    }

    let (mut current_url, mut pinned_addrs) =
        match validate_fetch_url(raw_url, cfg.allow_private_ips).await {
            Ok(pair) => pair,
            Err(err) => return json!({"ok": false, "url": raw_url, "error": err}),
        };

    let mut resp_opt = None;
    for _hop in 0..=MAX_REDIRECTS {
        // Pin DNS resolution to the exact validated IP addresses per hop to defeat DNS rebinding TOCTOU.
        let mut cb = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(cfg.fetch_timeout_secs.clamp(5, 60)))
            .user_agent(BROWSER_UA)
            .redirect(reqwest::redirect::Policy::none());
        if !pinned_addrs.is_empty()
            && let Some(host) = current_url.host_str()
            && host.trim_matches(&['[', ']'][..]).parse::<IpAddr>().is_err()
        {
            cb = cb.resolve_to_addrs(host, &pinned_addrs);
        }
        let hop_client = cb.build().expect("web hop client builds");

        let req = hop_client
            .get(current_url.clone())
            .header(ACCEPT, "text/html, text/markdown, text/plain, application/json;q=0.8")
            .header(USER_AGENT, BROWSER_UA)
            .send();

        let resp = tokio::select! {
            _ = cancel.cancelled() => {
                return json!({"ok": false, "cancelled": true, "url": current_url.as_str(), "error": "URL fetch cancelled."});
            }
            r = req => match r {
                Ok(resp) => resp,
                Err(err) => return json!({"ok": false, "url": current_url.as_str(), "error": format!("Failed to fetch URL: {err}")}),
            }
        };

        if resp.status().is_redirection() {
            let Some(loc) = resp.headers().get("location").and_then(|v| v.to_str().ok()) else {
                return json!({"ok": false, "url": current_url.as_str(), "error": "Redirect response missing Location header."});
            };
            let next_raw = match current_url.join(loc) {
                Ok(u) => u.to_string(),
                Err(err) => return json!({"ok": false, "error": format!("Invalid redirect URL '{loc}': {err}")}),
            };
            match validate_fetch_url(&next_raw, cfg.allow_private_ips).await {
                Ok((u, addrs)) => {
                    current_url = u;
                    pinned_addrs = addrs;
                }
                Err(err) => return json!({"ok": false, "url": next_raw, "error": err}),
            }
            continue;
        }

        resp_opt = Some(resp);
        break;
    }

    let Some(resp) = resp_opt else {
        return json!({"ok": false, "url": raw_url, "error": "Too many redirects."});
    };

    if !resp.status().is_success() {
        return json!({
            "ok": false,
            "url": current_url.as_str(),
            "status": resp.status().as_u16(),
            "error": format!("HTTP {} fetching {}", resp.status().as_u16(), current_url),
        });
    }

    let content_type = resp
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("text/html")
        .to_ascii_lowercase();

    // Stream body up to MAX_FETCH_BYTES
    let mut raw_bytes = Vec::new();
    let mut stream = resp.bytes_stream();
    while let Some(item) = tokio::select! {
        _ = cancel.cancelled() => {
            return json!({"ok": false, "cancelled": true, "url": current_url.as_str(), "error": "URL fetch cancelled."});
        }
        next = stream.next() => next,
    } {
        match item {
            Ok(chunk) => {
                let remaining = MAX_FETCH_BYTES.saturating_sub(raw_bytes.len());
                if remaining == 0 {
                    break;
                }
                let take = chunk.len().min(remaining);
                raw_bytes.extend_from_slice(&chunk[..take]);
                if take < chunk.len() {
                    break;
                }
            }
            Err(err) => {
                return json!({"ok": false, "url": current_url.as_str(), "error": format!("Read error: {err}")});
            }
        }
    }

    let raw_text = String::from_utf8_lossy(&raw_bytes).into_owned();
    let (title, full_markdown) = if content_type.contains("html") {
        html_to_clean_markdown(&raw_text)
    } else {
        (String::new(), raw_text)
    };

    let total_chars = full_markdown.chars().count();
    let max_chars = max_chars_override
        .unwrap_or(cfg.max_fetch_chars)
        .clamp(500, 60_000);
    let truncated = total_chars > max_chars;

    let mut artifact_path: Option<String> = None;
    if truncated
        && let Some(dir) = offload_dir
        && std::fs::create_dir_all(dir).is_ok()
    {
        let hash = crc32fast::hash(current_url.as_str().as_bytes());
        let p = dir.join(format!("web_{hash:08x}.md"));
        if std::fs::write(&p, full_markdown.as_bytes()).is_ok() {
            artifact_path = Some(p.to_string_lossy().to_string());
        }
    }

    let focus = focus_query.map(str::trim).unwrap_or("");
    let returned = if truncated && !focus.is_empty() {
        filter_markdown_by_focus(&full_markdown, focus, max_chars)
    } else if truncated {
        full_markdown.chars().take(max_chars).collect()
    } else {
        full_markdown
    };

    let mut out = json!({
        "ok": true,
        "url": current_url.as_str(),
        "title": title,
        "content": returned,
        "total_chars": total_chars,
        "truncated": truncated,
    });
    if !focus.is_empty() && truncated {
        out["filtered_by_focus"] = json!(focus);
    }
    if let Some(ap) = artifact_path {
        out["artifact_path"] = json!(ap);
        out["note"] = json!("Full page Markdown saved to artifact_path; use read_file_lines if you need other sections.");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::{header, StatusCode};
    use axum::routing::{get, post};
    use axum::Router;
    use tokio::net::TcpListener;

    #[test]
    fn parses_ddg_searxng_gemini_and_filters_markdown() {
        let ddg = r#"
            <div class="result">
                <a class="result__a" href="//duckduckgo.com/l/?uddg=https%3A%2F%2Frust-lang.org%2F">Rust Language</a>
                <a class="result__snippet">Systems programming language.</a>
            </div>
        "#;
        let parsed = parse_ddg_html(ddg, 5);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0]["url"], "https://rust-lang.org/");
        assert_eq!(parsed[0]["title"], "Rust Language");

        let sx = json!({
            "results": [
                {"title": "Tokio", "url": "https://tokio.rs", "content": "Async runtime", "engine": "google"}
            ]
        });
        let sx_res = parse_searxng_json(&sx, 5);
        assert_eq!(sx_res.len(), 1);
        assert_eq!(sx_res[0]["engine"], "google");

        let gem = json!({
            "candidates": [{
                "content": {"parts": [{"text": "Rust 2024 was stabilized."}]},
                "groundingMetadata": {
                    "groundingChunks": [
                        {"web": {"uri": "https://blog.rust-lang.org/", "title": "Rust Blog"}}
                    ]
                }
            }]
        });
        let (ans, cites) = parse_gemini_grounding(&gem, 5);
        assert!(ans.contains("Rust 2024"));
        assert_eq!(cites.len(), 1);
        assert_eq!(cites[0]["title"], "Rust Blog");

        let html = "<html><head><title>Demo</title><script>alert(1)</script></head><body><nav>Menu</nav><article><h1>Guide</h1><p>Alpha intro.</p><p>The secret dragon lives in the obsidian mountain.</p></article><footer>Footer</footer></body></html>";
        let (title, md) = html_to_clean_markdown(html);
        assert_eq!(title, "Demo");
        assert!(!md.contains("alert(1)"));
        assert!(!md.contains("Menu"));
        assert!(md.contains("obsidian mountain"));

        let long_doc = format!("{}\n\n{}\n\n{}", "filler text ".repeat(100), "The obsidian dragon breathes blue plasma.", "other filler ".repeat(100));
        let focused = filter_markdown_by_focus(&long_doc, "obsidian dragon plasma", 200);
        assert!(focused.contains("obsidian dragon"));
    }

    #[tokio::test]
    async fn blocks_ssrf_loopback_and_redirect_to_localhost() {
        assert!(validate_fetch_url("http://127.0.0.1:7860/v1/server/shutdown", false).await.is_err());
        assert!(validate_fetch_url("http://169.254.169.254/latest/meta-data", false).await.is_err());
        assert!(validate_fetch_url("http://10.0.0.1/admin", false).await.is_err());
        assert!(validate_fetch_url("file:///etc/passwd", false).await.is_err());

        // Mock server testing SearXNG + Gemini Grounding + redirect-safe fetch_url
        let app = Router::new()
            .route(
                "/search",
                get(|| async {
                    axum::Json(json!({
                        "results": [{"title": "Local Hit", "url": "https://example.com", "content": "Snippet"}]
                    }))
                }),
            )
            .route(
                "/models/gemini-3.5-flash-lite:generateContent",
                post(|| async {
                    axum::Json(json!({
                        "candidates": [{
                            "content": {"parts": [{"text": "Grounded answer"}]},
                            "groundingMetadata": {
                                "groundingChunks": [{"web": {"uri": "https://example.org", "title": "Example Org"}}],
                                "groundingSupports": [{
                                    "segment": {"text": "Grounded snippet text"},
                                    "groundingChunkIndices": [0]
                                }]
                            }
                        }]
                    }))
                }),
            )
            .route(
                "/redir-to-local",
                get(|| async {
                    (
                        StatusCode::FOUND,
                        [(header::LOCATION, "http://169.254.169.254/secret")],
                        "",
                    )
                }),
            );

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let base = format!("http://{addr}");
        let sx = search_searxng("rust", 5, &base, 5, &CancellationToken::new()).await;
        assert_eq!(sx["ok"], true);
        assert_eq!(sx["count"], 1);

        let gm = search_gemini_grounding(
            "rust",
            5,
            "gemini-2.5-flash",
            "test-key",
            Some(&base),
            5,
            &CancellationToken::new(),
        )
        .await;
        assert_eq!(gm["ok"], true);
        assert_eq!(gm["answer"], "Grounded answer");
        assert_eq!(gm["count"], 1);

        // Even if private IPs were allowed for initial test, redirect to metadata IP must fail when allow_private_ips=false
        let cfg = WebConfig::default();
        let blocked = fetch_url(
            &format!("{base}/redir-to-local"),
            None,
            None,
            &cfg,
            None,
            &CancellationToken::new(),
        )
        .await;
        assert_eq!(blocked["ok"], false);
        assert!(blocked["error"].as_str().unwrap().contains("SSRF"));
    }
}
