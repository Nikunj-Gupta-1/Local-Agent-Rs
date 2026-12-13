use axum::extract::{ConnectInfo, Request, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::json;
use std::net::SocketAddr;
use std::sync::{Arc, RwLock};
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
        || headers.contains_key("forwarded")
        || headers.contains_key("tailscale-user-login")
    {
        return false;
    }
    let Some(host) = headers.get(header::HOST).and_then(|v| v.to_str().ok()) else {
        return true;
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

pub fn build_session_cookie_header(token: &str, max_age_secs: i64) -> String {
    format!(
        "{SESSION_COOKIE_NAME}={token}; Path=/; HttpOnly; SameSite=Lax; Max-Age={max_age_secs}"
    )
}

/// Axum middleware enforcing Bearer token, HttpOnly session cookie, or (in `--serve` mode) loopback auto-auth.
pub async fn require_auth(
    State(auth): State<AuthConfig>,
    req: Request,
    next: Next,
) -> Response {
    let peer = req
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|ci| ci.0);
    if is_authenticated_request(&auth, peer, req.headers()) {
        next.run(req).await
    } else {
        (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "Unauthorized" })),
        )
            .into_response()
    }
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
