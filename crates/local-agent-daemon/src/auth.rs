use axum::extract::{ConnectInfo, Request, State};
use axum::http::{header, HeaderMap, Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::json;
use std::net::SocketAddr;
use std::sync::{Arc, RwLock};
use url::Url;
use uuid::Uuid;

pub const SESSION_COOKIE_NAME: &str = "local_agent_session";

/// Generate a 64-character hex Bearer/session token.
pub fn generate_token() -> String {
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}

/// Generate a shorter, mobile-friendly 32-character persistent remote access token.
pub fn generate_remote_token() -> String {
    Uuid::new_v4().simple().to_string()
}

/// Constant-time equality check over two byte slices.
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

#[derive(Clone)]
pub struct AuthConfig {
    pub token: Arc<RwLock<String>>,
    pub auto_auth_localhost: bool,
}

impl AuthConfig {
    pub fn current_token(&self) -> String {
        self.token.read().expect("auth token rwlock").clone()
    }

    pub fn set_token(&self, next: String) {
        *self.token.write().expect("auth token rwlock") = next;
    }

    pub fn matches(&self, candidate: &str) -> bool {
        let expected = self.current_token();
        !expected.is_empty() && constant_time_eq(candidate.as_bytes(), expected.as_bytes())
    }
}

pub fn extract_bearer_token(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer ").or_else(|| s.strip_prefix("bearer ")))
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

pub fn extract_cookie_token(headers: &HeaderMap) -> Option<String> {
    for val in headers.get_all(header::COOKIE) {
        let Ok(raw) = val.to_str() else { continue };
        for part in raw.split(';') {
            let trimmed = part.trim();
            if let Some(v) = trimmed.strip_prefix(&format!("{SESSION_COOKIE_NAME}=")) {
                let cleaned = v.trim().trim_matches('"');
                if !cleaned.is_empty() {
                    return Some(cleaned.to_string());
                }
            }
        }
    }
    None
}

/// Verify both TCP peer IP is loopback, no reverse-proxy forwarding headers are present,
/// and `Host` header is loopback (guards against DNS rebinding & Tailscale Serve proxy bypass).
pub fn is_loopback_peer_and_host(peer: Option<SocketAddr>, headers: &HeaderMap) -> bool {
    let Some(addr) = peer else {
        return false;
    };
    if !addr.ip().is_loopback() {
        return false;
    }
    if headers.contains_key("x-forwarded-for")
        || headers.contains_key("x-forwarded-host")
        || headers.contains_key("x-forwarded-proto")
        || headers.contains_key("x-real-ip")
        || headers.contains_key("forwarded")
        || headers.contains_key("tailscale-user-login")
    {
        return false;
    }
    // Fail closed if Host header is missing (guards against HTTP/1.0 / proxy bypass)
    let Some(host) = headers.get(header::HOST).and_then(|v| v.to_str().ok()) else {
        return false;
    };
    let host_only = if let Some(rest) = host.strip_prefix('[') {
        rest.split(']').next().unwrap_or("")
    } else {
        host.split(':').next().unwrap_or("")
    };
    matches!(
        host_only.to_ascii_lowercase().as_str(),
        "127.0.0.1" | "localhost" | "::1"
    )
}

pub fn is_authenticated_request(
    auth: &AuthConfig,
    peer: Option<SocketAddr>,
    headers: &HeaderMap,
) -> bool {
    if let Some(bearer) = extract_bearer_token(headers)
        && auth.matches(bearer)
    {
        return true;
    }
    if let Some(cookie) = extract_cookie_token(headers)
        && auth.matches(&cookie)
    {
        return true;
    }
    auth.auto_auth_localhost && is_loopback_peer_and_host(peer, headers)
}

/// Parse a `Host` header value into `(lowercase_host_without_brackets, optional_port)`.
fn parse_host_and_port(raw_host: &str) -> Option<(String, Option<u16>)> {
    let trimmed = raw_host.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(rest) = trimmed.strip_prefix('[') {
        let (addr, after) = rest.split_once(']')?;
        let port = if let Some(p_str) = after.strip_prefix(':') {
            Some(p_str.parse::<u16>().ok()?)
        } else if after.is_empty() {
            None
        } else {
            return None;
        };
        Some((addr.to_ascii_lowercase(), port))
    } else if let Some((h, p_str)) = trimmed.rsplit_once(':') {
        let port = p_str.parse::<u16>().ok()?;
        Some((h.to_ascii_lowercase(), Some(port)))
    } else {
        Some((trimmed.to_ascii_lowercase(), None))
    }
}

/// Guard mutating browser requests against drive-by cross-site & cross-port CSRF on localhost auto-auth / cookie auth.
pub fn passes_csrf_check(auth: &AuthConfig, method: &Method, headers: &HeaderMap) -> bool {
    if matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS) {
        return true;
    }
    // Only exempt requests carrying a VALID Bearer token (cannot be forged by ambient browser cookies).
    if let Some(bearer) = extract_bearer_token(headers)
        && auth.matches(bearer)
    {
        return true;
    }
    if let Some(sfs) = headers.get("sec-fetch-site").and_then(|v| v.to_str().ok())
        && sfs.eq_ignore_ascii_case("cross-site")
    {
        return false;
    }
    if let Some(origin) = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) {
        // Fail closed on `Origin: null` (sandboxed iframe) or malformed Origin/Host headers!
        let Ok(origin_url) = Url::parse(origin) else {
            return false;
        };
        let Some(origin_host_raw) = origin_url.host_str() else {
            return false;
        };
        let origin_host = origin_host_raw
            .trim_matches(&['[', ']'][..])
            .to_ascii_lowercase();
        let origin_port = origin_url.port_or_known_default();

        let Some(req_host_raw) = headers.get(header::HOST).and_then(|v| v.to_str().ok()) else {
            return false;
        };
        let Some((req_host, req_port_opt)) = parse_host_and_port(req_host_raw) else {
            return false;
        };
        let req_port = req_port_opt.or_else(|| {
            if origin_url.scheme() == "https" {
                Some(443)
            } else {
                Some(80)
            }
        });
        if origin_host != req_host || origin_port != req_port {
            return false;
        }
    }
    true
}

pub fn build_session_cookie_header(token: &str, max_age_secs: i64) -> String {
    format!(
        "{SESSION_COOKIE_NAME}={token}; Path=/; HttpOnly; SameSite=Lax; Max-Age={max_age_secs}"
    )
}

pub fn build_session_cookie_header_for(
    headers: &HeaderMap,
    token: &str,
    max_age_secs: i64,
) -> String {
    let is_https = headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|p| p.eq_ignore_ascii_case("https"));
    if is_https {
        format!(
            "{SESSION_COOKIE_NAME}={token}; Path=/; HttpOnly; SameSite=Lax; Secure; Max-Age={max_age_secs}"
        )
    } else {
        build_session_cookie_header(token, max_age_secs)
    }
}

/// Axum middleware enforcing Bearer token, HttpOnly session cookie, or (in `--serve` mode) loopback auto-auth,
/// plus cross-site CSRF protection on mutating requests.
pub async fn require_auth(
    State(auth): State<AuthConfig>,
    req: Request,
    next: Next,
) -> Response {
    let peer = req
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|ci| ci.0);
    if !is_authenticated_request(&auth, peer, req.headers()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "Unauthorized" })),
        )
            .into_response();
    }
    if !passes_csrf_check(&auth, req.method(), req.headers()) {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({ "error": "Cross-site request blocked (CSRF protection)" })),
        )
            .into_response();
    }
    next.run(req).await
}

/// Legacy single-token Bearer auth middleware (preserved for backwards compatibility).
pub async fn require_bearer_auth(
    State(expected): State<Arc<String>>,
    req: Request,
    next: Next,
) -> Response {
    match extract_bearer_token(req.headers()) {
        Some(tok) if constant_time_eq(tok.as_bytes(), expected.as_bytes()) => next.run(req).await,
        _ => (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "Unauthorized" })),
        )
            .into_response(),
    }
}
