use crate::auth::{
    build_session_cookie_header, generate_remote_token, is_authenticated_request,
    is_loopback_peer_and_host, require_auth, AuthConfig,
};
use crate::network::{detect_network_info, NetworkInfo};
use crate::static_web::serve_web_asset;
use async_stream::stream;
use axum::extract::{ConnectInfo, Path as AxumPath, Query, Request, State};
use axum::http::{header, HeaderValue, StatusCode, Uri};
use axum::middleware;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, patch, post};
use axum::{Json, Router};
use local_agent_core::agents::engine::AgentEngine;
use local_agent_core::config::{expand_tilde, AppConfig};
use local_agent_core::providers::build_provider;
use local_agent_core::session::{SessionRecord, SessionSummary};
use local_agent_core::tools::files::{list_workspace_tree, read_file, stat_file};
use local_agent_core::tools::guard::{strip_windows_verbatim, GuardError};
use local_agent_core::types::{
    AgentEvent, ChatMessage, ClassifierMode, ConnectionTestResult, ContextMode, HitlResponse,
    MemoryItem, ProviderKind, SafetyMode, ScratchpadSnapshot,
};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::convert::Infallible;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use tokio_util::sync::CancellationToken;

#[derive(Clone)]
pub struct DaemonState {
    pub engine: Arc<AgentEngine>,
    pub config_path: Arc<PathBuf>,
    pub token: Arc<String>,
    pub shutdown: CancellationToken,
}

#[derive(Clone)]
pub struct DaemonRouterOptions {
    pub auth: AuthConfig,
    pub web_dir: Option<PathBuf>,
    pub network: NetworkInfo,
    pub bind_host: String,
    pub port: u16,
    pub serve_mode: bool,
}

#[derive(Clone)]
struct RouterCtx {
    daemon: DaemonState,
    opts: DaemonRouterOptions,
    network: Arc<RwLock<NetworkInfo>>,
}

#[derive(Debug, Serialize)]
pub struct DaemonStateResponse {
    pub config: AppConfig,
    pub config_path: String,
    pub active_session_id: String,
    pub active_history: Vec<ChatMessage>,
    pub is_running: bool,
    pub workspace_root: String,
    pub active_model: String,
    pub context_window: usize,
    pub saved_models: BTreeMap<ProviderKind, Vec<String>>,
    pub scratchpad: ScratchpadSnapshot,
    pub sessions: Vec<SessionSummary>,
    pub version: String,
}

#[derive(Debug, Deserialize, Default)]
#[serde(default)]
pub struct ProviderPatch {
    pub url: Option<String>,
    pub api_key: Option<String>,
    pub model: Option<String>,
    #[serde(default, with = "double_option")]
    pub context_window: Option<Option<usize>>,
    pub site_url: Option<String>,
    pub app_name: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
#[serde(default)]
pub struct ConfigPatch {
    pub full_config: Option<AppConfig>,
    pub active_provider: Option<ProviderKind>,
    pub context_mode: Option<ContextMode>,
    pub safety_mode: Option<SafetyMode>,
    pub enable_thinking: Option<bool>,
    pub send_thinking_control: Option<bool>,
    pub critic_enabled: Option<bool>,
    pub planner_enabled: Option<bool>,
    pub classifier_mode: Option<ClassifierMode>,
    #[serde(default, with = "double_option")]
    pub plan_approval: Option<Option<bool>>,
    pub max_subtasks: Option<usize>,
    pub max_turns_direct: Option<usize>,
    pub max_turns_subtask: Option<usize>,
    pub max_subtask_retries: Option<usize>,
    pub ollama_embeddings: Option<bool>,
    pub command_timeout_secs: Option<u64>,
    pub workspace_root: Option<String>,
    pub provider_updates: Option<BTreeMap<ProviderKind, ProviderPatch>>,
}

mod double_option {
    use super::*;

    pub fn deserialize<'de, T, D>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
    where
        T: Deserialize<'de>,
        D: Deserializer<'de>,
    {
        Deserialize::deserialize(deserializer).map(Some)
    }
}

#[derive(Debug, Deserialize)]
pub struct AuthLoginRequest {
    pub token: String,
}

#[derive(Debug, Deserialize, Default)]
#[serde(default)]
pub struct RotateTokenRequest {
    pub token: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct TestProviderRequest {
    pub provider: ProviderKind,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct StartRunRequest {
    pub prompt: String,
    #[serde(default)]
    pub session_id: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct RedirectRequest {
    pub feedback: String,
}

#[derive(Debug, Deserialize, Default)]
#[serde(default)]
pub struct CreateSessionRequest {
    pub title: Option<String>,
    pub workspace_root: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct RenameSessionRequest {
    pub title: String,
}

#[derive(Debug, Deserialize, Default)]
#[serde(default)]
pub struct SessionsQuery {
    pub limit: Option<usize>,
}

#[derive(Debug, Deserialize, Default)]
#[serde(default)]
pub struct TreeQuery {
    pub root: Option<String>,
    pub max_depth: Option<usize>,
    pub max_nodes: Option<usize>,
}

#[derive(Debug, Deserialize)]
pub struct PreviewQuery {
    pub path: String,
    #[serde(default)]
    pub max_bytes: Option<usize>,
}

#[derive(Debug, Deserialize, Default)]
#[serde(default)]
pub struct BrowseQuery {
    pub path: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct SetWorkspaceRootRequest {
    pub path: String,
}

#[derive(Debug, Deserialize, Default)]
#[serde(default)]
pub struct MemoryQuery {
    pub q: Option<String>,
    pub scope: Option<String>,
    pub limit: Option<usize>,
}

#[derive(Debug, Deserialize, Default)]
#[serde(default)]
pub struct ClearMemoryRequest {
    pub scope: Option<String>,
}

/// Default sidecar router (strict Bearer/cookie auth, no loopback auto-auth — 100% compatible with tests & macOS sidecar).
pub fn build_router(state: DaemonState) -> Router {
    let auth = AuthConfig {
        token: Arc::new(RwLock::new(state.token.as_ref().clone())),
        auto_auth_localhost: false,
    };
    let opts = DaemonRouterOptions {
        auth,
        web_dir: None,
        network: detect_network_info(),
        bind_host: "127.0.0.1".to_string(),
        port: 0,
        serve_mode: false,
    };
    build_router_with_options(state, opts)
}

pub fn build_router_with_options(state: DaemonState, opts: DaemonRouterOptions) -> Router {
    let auth = opts.auth.clone();
    let network = Arc::new(RwLock::new(opts.network.clone()));
    let ctx = RouterCtx {
        daemon: state,
        opts,
        network,
    };

    let public_auth = Router::new()
        .route("/auth/status", get(auth_status))
        .route("/auth/login", post(auth_login))
        .route("/auth/logout", post(auth_logout));

    let protected_v1 = Router::new()
        .route("/health", get(health))
        .route("/state", get(get_state))
        .route("/config", patch(patch_config))
        .route("/server/info", get(server_info))
        .route("/server/token/rotate", post(rotate_token))
        .route("/server/shutdown", post(shutdown_daemon))
        .route("/providers/test", post(test_provider))
        .route("/runs", post(start_run))
        .route("/runs/interrupt", post(interrupt_run))
        .route("/runs/redirect", post(redirect_run))
        .route("/actions/{action_id}/respond", post(respond_hitl))
        .route("/session/reset", post(reset_session))
        .route("/sessions", get(list_sessions).post(create_session))
        .route(
            "/sessions/{id}",
            get(get_session).patch(rename_session).delete(delete_session),
        )
        .route("/sessions/{id}/activate", post(activate_session))
        .route("/workspace/tree", get(workspace_tree))
        .route("/workspace/preview", get(workspace_preview))
        .route("/workspace/browse", get(workspace_browse))
        .route("/workspace/root", post(set_workspace_root))
        .route("/memory", get(list_or_search_memory))
        .route("/memory/{id}", delete(delete_memory))
        .route("/memory/clear", post(clear_memory))
        .layer(middleware::from_fn_with_state(auth, require_auth));

    let v1 = public_auth.merge(protected_v1);

    Router::new()
        .nest("/v1", v1)
        .fallback(serve_static_fallback)
        .with_state(ctx)
}

async fn serve_static_fallback(State(ctx): State<RouterCtx>, uri: Uri) -> Response {
    serve_web_asset(ctx.opts.web_dir.as_deref(), uri).await
}

fn build_state_response(state: &DaemonState) -> DaemonStateResponse {
    let cfg = state.engine.config_snapshot();
    let roots = cfg.resolved_workspace_roots();
    let workspace_root = roots
        .first()
        .map(|p| {
            std::fs::canonicalize(p)
                .map(strip_windows_verbatim)
                .unwrap_or_else(|_| p.clone())
                .to_string_lossy()
                .into_owned()
        })
        .unwrap_or_else(|| ".".to_string());
    let profile = cfg.active_context_profile();
    let active_model = cfg.provider_settings(cfg.active_provider).model.clone();

    let mut saved_models = BTreeMap::new();
    for kind in ProviderKind::ALL {
        saved_models.insert(kind, cfg.saved_models(kind, &[]));
    }

    DaemonStateResponse {
        active_session_id: state.engine.active_session_id(),
        active_history: state.engine.active_history(),
        is_running: state.engine.is_running(),
        workspace_root,
        active_model,
        context_window: profile.context_window,
        saved_models,
        scratchpad: state.engine.scratchpad_snapshot(),
        sessions: state.engine.list_sessions(50),
        config: cfg,
        config_path: state.config_path.to_string_lossy().into_owned(),
        version: env!("CARGO_PKG_VERSION").to_string(),
    }
}

async fn current_network_info(ctx: &RouterCtx) -> NetworkInfo {
    let cached = ctx
        .network
        .read()
        .map(|g| g.clone())
        .unwrap_or_else(|_| ctx.opts.network.clone());

    let needs_refresh = cached.tailscale_ip.is_none()
        || cached
            .tailscale_dns
            .as_deref()
            .is_none_or(|dns| !dns.contains('.'));

    if !needs_refresh {
        return cached;
    }

    if let Ok(fresh) = tokio::task::spawn_blocking(detect_network_info).await {
        let mut updated = cached.clone();
        if fresh.tailscale_ip.is_some() {
            updated.tailscale_ip = fresh.tailscale_ip;
        }
        if let Some(ref dns) = fresh.tailscale_dns
            && (dns.contains('.') || updated.tailscale_dns.is_none())
        {
            updated.tailscale_dns = fresh.tailscale_dns;
        }
        if let Ok(mut guard) = ctx.network.write() {
            *guard = updated.clone();
        }
        return updated;
    }

    cached
}

fn build_server_info_json(ctx: &RouterCtx, net: &NetworkInfo) -> Value {
    let port = ctx.opts.port;
    let token = ctx.opts.auth.current_token();
    let local_url = format!("http://127.0.0.1:{port}");
    let tailscale_url = net
        .tailscale_ip
        .as_ref()
        .map(|ip| format!("http://{ip}:{port}"));
    let tailscale_dns_url = net
        .tailscale_dns
        .as_ref()
        .map(|dns| format!("http://{dns}:{port}"));
    let pair_base = tailscale_url
        .as_ref()
        .or(tailscale_dns_url.as_ref())
        .unwrap_or(&local_url);
    let pair_url = format!("{pair_base}/?pair={token}");

    json!({
        "hostname": net.hostname,
        "os": net.os,
        "port": port,
        "bind_host": ctx.opts.bind_host,
        "serve_mode": ctx.opts.serve_mode,
        "web_ui_ready": ctx.opts.web_dir.is_some(),
        "local_url": local_url,
        "tailscale_ip": net.tailscale_ip,
        "tailscale_dns": net.tailscale_dns,
        "tailscale_url": tailscale_url,
        "tailscale_dns_url": tailscale_dns_url,
        "pair_url": pair_url,
        "access_token": token,
        "auto_auth_localhost": ctx.opts.auth.auto_auth_localhost,
        "version": env!("CARGO_PKG_VERSION"),
    })
}

fn api_error(status: StatusCode, msg: impl Into<String>) -> Response {
    (status, Json(json!({ "ok": false, "error": msg.into() }))).into_response()
}

fn guard_err_response(err: GuardError) -> Response {
    api_error(StatusCode::FORBIDDEN, err.to_string())
}

async fn auth_status(State(ctx): State<RouterCtx>, req: Request) -> Json<Value> {
    let peer_addr = req
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|c| c.0);
    let headers = req.headers();
    let authenticated = is_authenticated_request(&ctx.opts.auth, peer_addr, headers);
    let localhost = is_loopback_peer_and_host(peer_addr, headers);
    Json(json!({
        "authenticated": authenticated,
        "localhost": localhost,
        "auto_auth_localhost": ctx.opts.auth.auto_auth_localhost,
        "hostname": ctx.opts.network.hostname,
        "version": env!("CARGO_PKG_VERSION"),
    }))
}

async fn auth_login(
    State(ctx): State<RouterCtx>,
    Json(req): Json<AuthLoginRequest>,
) -> Response {
    let candidate = req.token.trim();
    if !ctx.opts.auth.matches(candidate) {
        return api_error(StatusCode::UNAUTHORIZED, "Invalid access token");
    }
    let cookie = build_session_cookie_header(candidate, 60 * 60 * 24 * 30);
    let mut resp = Json(json!({ "ok": true })).into_response();
    if let Ok(val) = HeaderValue::from_str(&cookie) {
        resp.headers_mut().insert(header::SET_COOKIE, val);
    }
    resp
}

async fn auth_logout() -> Response {
    let cookie = build_session_cookie_header("", 0);
    let mut resp = Json(json!({ "ok": true })).into_response();
    if let Ok(val) = HeaderValue::from_str(&cookie) {
        resp.headers_mut().insert(header::SET_COOKIE, val);
    }
    resp
}

async fn health() -> Json<Value> {
    Json(json!({
        "ok": true,
        "version": env!("CARGO_PKG_VERSION"),
    }))
}

async fn get_state(State(ctx): State<RouterCtx>) -> Json<DaemonStateResponse> {
    Json(build_state_response(&ctx.daemon))
}

async fn server_info(State(ctx): State<RouterCtx>) -> Json<Value> {
    let net = current_network_info(&ctx).await;
    Json(build_server_info_json(&ctx, &net))
}

async fn rotate_token(
    State(ctx): State<RouterCtx>,
    body: Option<Json<RotateTokenRequest>>,
) -> Response {
    let custom = body
        .and_then(|b| b.0.token)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let next_token = match custom {
        Some(t) if t.len() < 8 => {
            return api_error(
                StatusCode::BAD_REQUEST,
                "Custom access token must be at least 8 characters",
            );
        }
        Some(t) => t,
        None => generate_remote_token(),
    };

    ctx.opts.auth.set_token(next_token.clone());
    let mut cfg = ctx.daemon.engine.config_snapshot();
    cfg.server.access_token = next_token.clone();
    ctx.daemon.engine.update_config(cfg.clone());
    if let Err(err) = cfg.save_atomic(&ctx.daemon.config_path) {
        return api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Failed to persist new token: {err}"),
        );
    }

    let cookie = build_session_cookie_header(&next_token, 60 * 60 * 24 * 30);
    let net = current_network_info(&ctx).await;
    let mut resp = Json(build_server_info_json(&ctx, &net)).into_response();
    if let Ok(val) = HeaderValue::from_str(&cookie) {
        resp.headers_mut().insert(header::SET_COOKIE, val);
    }
    resp
}

async fn shutdown_daemon(State(ctx): State<RouterCtx>) -> Json<Value> {
    ctx.daemon.engine.interrupt();
    let cancel = ctx.daemon.shutdown.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        cancel.cancel();
    });
    Json(json!({ "ok": true, "message": "Daemon shutting down cleanly." }))
}

async fn patch_config(
    State(ctx): State<RouterCtx>,
    Json(patch): Json<ConfigPatch>,
) -> Response {
    let mut cfg = if let Some(full) = patch.full_config {
        full
    } else {
        ctx.daemon.engine.config_snapshot()
    };

    if let Some(p) = patch.active_provider {
        cfg.active_provider = p;
    }
    if let Some(m) = patch.context_mode {
        cfg.context_mode = m;
    }
    if let Some(s) = patch.safety_mode {
        cfg.safety_mode = s;
    }
    if let Some(v) = patch.enable_thinking {
        cfg.agents.enable_thinking = v;
    }
    if let Some(v) = patch.send_thinking_control {
        cfg.agents.send_thinking_control = v;
    }
    if let Some(v) = patch.critic_enabled {
        cfg.agents.critic_enabled = v;
    }
    if let Some(v) = patch.planner_enabled {
        cfg.agents.planner_enabled = v;
    }
    if let Some(v) = patch.classifier_mode {
        cfg.agents.classifier_mode = v;
    }
    if let Some(v) = patch.plan_approval {
        cfg.agents.plan_approval = v;
    }
    if let Some(v) = patch.max_subtasks {
        cfg.agents.max_subtasks = v.clamp(1, 30);
    }
    if let Some(v) = patch.max_turns_direct {
        cfg.agents.max_turns_direct = v.clamp(1, 50);
    }
    if let Some(v) = patch.max_turns_subtask {
        cfg.agents.max_turns_subtask = v.clamp(1, 50);
    }
    if let Some(v) = patch.max_subtask_retries {
        cfg.agents.max_subtask_retries = v.clamp(0, 10);
    }
    if let Some(v) = patch.ollama_embeddings {
        cfg.agents.ollama_embeddings = v;
    }
    if let Some(v) = patch.command_timeout_secs {
        cfg.workspace.command_timeout_secs = v.clamp(1, 600);
    }
    if let Some(ws) = patch.workspace_root {
        let expanded = expand_tilde(Path::new(ws.trim()));
        if !expanded.is_dir() {
            return api_error(
                StatusCode::BAD_REQUEST,
                format!("Workspace directory does not exist: {}", expanded.display()),
            );
        }
        let clean = std::fs::canonicalize(&expanded)
            .map(strip_windows_verbatim)
            .unwrap_or(expanded);
        cfg.workspace.roots = vec![clean];
    }

    if let Some(updates) = patch.provider_updates {
        for (kind, ppatch) in updates {
            if let Some(url) = ppatch.url {
                cfg.set_provider_url(kind, &url);
            }
            if let Some(key) = ppatch.api_key {
                cfg.provider_settings_mut(kind).api_key = key;
            }
            if let Some(model) = ppatch.model {
                cfg.set_provider_model(kind, &model, true);
            }
            if let Some(ctx_win) = ppatch.context_window {
                cfg.provider_settings_mut(kind).context_window = ctx_win;
            }
            if let Some(site_url) = ppatch.site_url {
                cfg.provider_settings_mut(kind).site_url = if site_url.trim().is_empty() {
                    None
                } else {
                    Some(site_url)
                };
            }
            if let Some(app_name) = ppatch.app_name {
                cfg.provider_settings_mut(kind).app_name = if app_name.trim().is_empty() {
                    None
                } else {
                    Some(app_name)
                };
            }
        }
    }

    cfg.normalize_all_urls();
    ctx.daemon.engine.update_config(cfg.clone());
    if let Err(err) = cfg.save_atomic(&ctx.daemon.config_path) {
        return api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Failed to save config: {err}"),
        );
    }

    Json(build_state_response(&ctx.daemon)).into_response()
}

async fn test_provider(
    State(ctx): State<RouterCtx>,
    Json(req): Json<TestProviderRequest>,
) -> Json<ConnectionTestResult> {
    let mut cfg = ctx.daemon.engine.config_snapshot();
    if let Some(url) = req.url {
        cfg.set_provider_url(req.provider, &url);
    }
    if let Some(key) = req.api_key {
        cfg.provider_settings_mut(req.provider).api_key = key;
    }
    if let Some(model) = req.model {
        cfg.set_provider_model(req.provider, &model, false);
    }
    let provider = build_provider(&cfg, req.provider);
    let result = provider.test_connection(CancellationToken::new()).await;
    Json(result)
}

fn event_type_name(ev: &AgentEvent) -> &'static str {
    match ev {
        AgentEvent::RunStart { .. } => "run_start",
        AgentEvent::MemoryRecalled { .. } => "memory_recalled",
        AgentEvent::RouteSelected { .. } => "route_selected",
        AgentEvent::Status { .. } => "status",
        AgentEvent::UsageMetrics { .. } => "usage_metrics",
        AgentEvent::PlannerStart => "planner_start",
        AgentEvent::PlanCreated { .. } => "plan_created",
        AgentEvent::PlanApprovalRequired { .. } => "plan_approval_required",
        AgentEvent::PlanUpdated { .. } => "plan_updated",
        AgentEvent::SubtaskStart { .. } => "subtask_start",
        AgentEvent::SubtaskStatusChanged { .. } => "subtask_status_changed",
        AgentEvent::TurnStart { .. } => "turn_start",
        AgentEvent::Thinking { .. } => "thinking",
        AgentEvent::Token { .. } => "token",
        AgentEvent::ToolApprovalRequired { .. } => "tool_approval_required",
        AgentEvent::ToolExecuting { .. } => "tool_executing",
        AgentEvent::ToolResult { .. } => "tool_result",
        AgentEvent::AskUser { .. } => "ask_user",
        AgentEvent::UserNotification { .. } => "user_notification",
        AgentEvent::AgentMessage { .. } => "agent_message",
        AgentEvent::SubtaskEvaluated { .. } => "subtask_evaluated",
        AgentEvent::ScratchpadUpdated { .. } => "scratchpad_updated",
        AgentEvent::Interrupted { .. } => "interrupted",
        AgentEvent::Error { .. } => "error",
        AgentEvent::Complete { .. } => "complete",
    }
}

async fn start_run(
    State(ctx): State<RouterCtx>,
    Json(req): Json<StartRunRequest>,
) -> Response {
    if req.prompt.trim().is_empty() {
        return api_error(StatusCode::BAD_REQUEST, "Prompt cannot be empty");
    }

    let (_run_id, mut rx) = ctx.daemon.engine.start_run(req.prompt, req.session_id);
    let sse_stream = stream! {
        while let Some(ev) = rx.recv().await {
            let ev_name = event_type_name(&ev);
            if let Ok(json_str) = serde_json::to_string(&ev) {
                yield Ok::<Event, Infallible>(Event::default().event(ev_name).data(json_str));
            }
        }
    };

    let mut resp = Sse::new(sse_stream)
        .keep_alive(KeepAlive::default())
        .into_response();
    // Explicitly enforce UTF-8 on SSE so no client ever falls back to ISO-8859-1.
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream; charset=utf-8"),
    );
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    resp.headers_mut()
        .insert("x-accel-buffering", HeaderValue::from_static("no"));
    resp
}

async fn respond_hitl(
    State(ctx): State<RouterCtx>,
    AxumPath(action_id): AxumPath<String>,
    Json(body): Json<HitlResponse>,
) -> Response {
    if ctx.daemon.engine.submit_hitl_response(&action_id, body) {
        Json(json!({ "ok": true })).into_response()
    } else {
        api_error(
            StatusCode::NOT_FOUND,
            format!("No pending HITL action for id '{action_id}'"),
        )
    }
}

async fn interrupt_run(State(ctx): State<RouterCtx>) -> Json<Value> {
    ctx.daemon.engine.interrupt();
    Json(json!({ "ok": true }))
}

async fn redirect_run(
    State(ctx): State<RouterCtx>,
    Json(req): Json<RedirectRequest>,
) -> Response {
    if req.feedback.trim().is_empty() {
        return api_error(StatusCode::BAD_REQUEST, "Redirect feedback cannot be empty");
    }
    ctx.daemon.engine.redirect(&req.feedback);
    Json(json!({ "ok": true })).into_response()
}

async fn reset_session(State(ctx): State<RouterCtx>) -> Json<Value> {
    let session_id = ctx.daemon.engine.reset_session();
    Json(json!({ "ok": true, "session_id": session_id }))
}

async fn list_sessions(
    State(ctx): State<RouterCtx>,
    Query(q): Query<SessionsQuery>,
) -> Json<Value> {
    let limit = q.limit.unwrap_or(50).clamp(1, 200);
    let sessions = ctx.daemon.engine.list_sessions(limit);
    let active_session_id = ctx.daemon.engine.active_session_id();
    Json(json!({
        "sessions": sessions,
        "active_session_id": active_session_id,
    }))
}

async fn create_session(
    State(ctx): State<RouterCtx>,
    body: Option<Json<CreateSessionRequest>>,
) -> Response {
    let req = body.map(|b| b.0).unwrap_or_default();
    let ws = req.workspace_root.unwrap_or_else(|| {
        ctx.daemon
            .engine
            .config_snapshot()
            .resolved_workspace_roots()
            .first()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|| ".".to_string())
    });

    match ctx
        .daemon
        .engine
        .session_store()
        .create_session(req.title.as_deref(), &ws)
    {
        Ok(summary) => {
            let _ = ctx.daemon.engine.load_session(&summary.id);
            Json(summary).into_response()
        }
        Err(err) => api_error(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    }
}

async fn get_session(
    State(ctx): State<RouterCtx>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    match ctx.daemon.engine.session_store().get_session(&id) {
        Ok(Some(rec)) => Json::<SessionRecord>(rec).into_response(),
        Ok(None) => api_error(StatusCode::NOT_FOUND, format!("Session '{id}' not found")),
        Err(err) => api_error(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    }
}

async fn activate_session(
    State(ctx): State<RouterCtx>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    match ctx.daemon.engine.load_session(&id) {
        Some(rec) => Json(rec).into_response(),
        None => api_error(StatusCode::NOT_FOUND, format!("Session '{id}' not found")),
    }
}

async fn rename_session(
    State(ctx): State<RouterCtx>,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<RenameSessionRequest>,
) -> Response {
    if req.title.trim().is_empty() {
        return api_error(StatusCode::BAD_REQUEST, "Title cannot be empty");
    }
    match ctx
        .daemon
        .engine
        .session_store()
        .rename_session(&id, &req.title)
    {
        Ok(true) => Json(json!({ "ok": true })).into_response(),
        Ok(false) => api_error(StatusCode::NOT_FOUND, format!("Session '{id}' not found")),
        Err(err) => api_error(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    }
}

async fn delete_session(
    State(ctx): State<RouterCtx>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let was_active = ctx.daemon.engine.active_session_id() == id;
    match ctx.daemon.engine.session_store().delete_session(&id) {
        Ok(deleted) => {
            if !deleted {
                return api_error(StatusCode::NOT_FOUND, format!("Session '{id}' not found"));
            }
            let active_session_id = if was_active {
                ctx.daemon.engine.reset_session()
            } else {
                ctx.daemon.engine.active_session_id()
            };
            Json(json!({
                "ok": true,
                "active_session_id": active_session_id,
            }))
            .into_response()
        }
        Err(err) => api_error(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    }
}

async fn workspace_tree(
    State(ctx): State<RouterCtx>,
    Query(q): Query<TreeQuery>,
) -> Response {
    let cfg = ctx.daemon.engine.config_snapshot();
    let roots = cfg.resolved_workspace_roots();
    let root_str = q.root.unwrap_or_else(|| {
        roots
            .first()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|| ".".to_string())
    });
    let max_depth = q.max_depth.unwrap_or(4).clamp(1, 10);
    let max_nodes = q.max_nodes.unwrap_or(500).clamp(10, 5_000);

    match list_workspace_tree(&root_str, &roots, max_depth, max_nodes) {
        Ok(nodes) => Json(json!({
            "root": root_str,
            "nodes": nodes,
        }))
        .into_response(),
        Err(err) => guard_err_response(err),
    }
}

async fn workspace_preview(
    State(ctx): State<RouterCtx>,
    Query(q): Query<PreviewQuery>,
) -> Response {
    let cfg = ctx.daemon.engine.config_snapshot();
    let roots = cfg.resolved_workspace_roots();
    let max_bytes = q.max_bytes.unwrap_or(65_536).clamp(1, 512_000);

    let mut file_res = match read_file(&q.path, &roots, max_bytes) {
        Ok(v) => v,
        Err(err) => return guard_err_response(err),
    };
    if let Ok(stat) = stat_file(&q.path, &roots)
        && let Some(obj) = file_res.as_object_mut()
    {
        for key in ["size_bytes", "modified", "total_lines", "suffix", "is_dir"] {
            if let Some(val) = stat.get(key) {
                obj.insert(key.to_string(), val.clone());
            }
        }
    }
    Json(file_res).into_response()
}

/// Remote directory browser allowing phone/laptop clients to pick and switch host workspace folders.
async fn workspace_browse(
    State(ctx): State<RouterCtx>,
    Query(q): Query<BrowseQuery>,
) -> Response {
    let cfg = ctx.daemon.engine.config_snapshot();
    let current_ws = cfg
        .resolved_workspace_roots()
        .first()
        .cloned()
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));

    let requested = q
        .path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| expand_tilde(Path::new(s)))
        .unwrap_or_else(|| current_ws.clone());

    let target = std::fs::canonicalize(&requested)
        .map(strip_windows_verbatim)
        .unwrap_or(requested);

    if !target.is_dir() {
        return api_error(
            StatusCode::BAD_REQUEST,
            format!("Directory does not exist: {}", target.display()),
        );
    }

    let mut dirs: Vec<Value> = Vec::new();
    if let Ok(rd) = std::fs::read_dir(&target) {
        let mut children: Vec<PathBuf> = rd
            .flatten()
            .filter_map(|e| {
                let p = e.path();
                if p.is_dir() { Some(p) } else { None }
            })
            .collect();
        children.sort_by(|a, b| {
            a.file_name()
                .map(|s| s.to_string_lossy().to_ascii_lowercase())
                .cmp(&b.file_name().map(|s| s.to_string_lossy().to_ascii_lowercase()))
        });
        for child in children.into_iter().take(250) {
            let name = child
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or_default()
                .to_string();
            if name.is_empty() || name.starts_with('$') {
                continue;
            }
            let clean = strip_windows_verbatim(child);
            dirs.push(json!({
                "name": name,
                "path": clean.to_string_lossy(),
            }));
        }
    }

    let parent = target
        .parent()
        .map(|p| strip_windows_verbatim(p.to_path_buf()).to_string_lossy().into_owned());

    let mut shortcuts: Vec<Value> = Vec::new();
    let home = expand_tilde(Path::new("~"));
    if home.is_dir() && home != Path::new("~") {
        let clean_home = std::fs::canonicalize(&home)
            .map(strip_windows_verbatim)
            .unwrap_or(home);
        shortcuts.push(json!({"label": "Home", "path": clean_home.to_string_lossy()}));
        for sub in ["Desktop", "Documents", "Projects"] {
            let sub_path = clean_home.join(sub);
            if sub_path.is_dir() {
                shortcuts.push(json!({"label": sub, "path": sub_path.to_string_lossy()}));
            }
        }
    }

    #[cfg(windows)]
    {
        for letter in b'C'..=b'Z' {
            let drive = format!("{}:\\", letter as char);
            if Path::new(&drive).is_dir() {
                shortcuts.push(json!({"label": format!("{}: Drive", letter as char), "path": drive}));
            }
        }
    }

    #[cfg(target_os = "macos")]
    {
        let home_mac = expand_tilde(Path::new("~"));
        if home_mac.is_dir() && home_mac != Path::new("~") {
            let clean_home = std::fs::canonicalize(&home_mac)
                .map(strip_windows_verbatim)
                .unwrap_or(home_mac);
            for sub in ["Downloads", "Developer"] {
                let sub_path = clean_home.join(sub);
                if sub_path.is_dir() {
                    shortcuts.push(json!({"label": sub, "path": sub_path.to_string_lossy()}));
                }
            }
        }

        if let Ok(vols) = std::fs::read_dir("/Volumes") {
            let mut mounts: Vec<(String, String)> = vols
                .filter_map(|e| e.ok())
                .filter(|e| e.path().is_dir())
                .filter_map(|e| {
                    let name = e.file_name().to_string_lossy().into_owned();
                    if name.starts_with('.') || name.is_empty() {
                        return None;
                    }
                    Some((name, e.path().to_string_lossy().into_owned()))
                })
                .collect();
            mounts.sort_by_key(|a| a.0.to_ascii_lowercase());
            for (name, path_str) in mounts.into_iter().take(12) {
                shortcuts.push(json!({"label": name, "path": path_str}));
            }
        }

        shortcuts.push(json!({"label": "Root (/)", "path": "/"}));
    }

    Json(json!({
        "ok": true,
        "path": target.to_string_lossy(),
        "parent": parent,
        "directories": dirs,
        "shortcuts": shortcuts,
    }))
    .into_response()
}

async fn set_workspace_root(
    State(ctx): State<RouterCtx>,
    Json(req): Json<SetWorkspaceRootRequest>,
) -> Response {
    let expanded = expand_tilde(Path::new(req.path.trim()));
    if !expanded.is_dir() {
        return api_error(
            StatusCode::BAD_REQUEST,
            format!("Workspace directory does not exist: {}", expanded.display()),
        );
    }
    let clean = std::fs::canonicalize(&expanded)
        .map(strip_windows_verbatim)
        .unwrap_or(expanded);
    ctx.daemon.engine.set_workspace_root(clean);
    let cfg = ctx.daemon.engine.config_snapshot();
    if let Err(err) = cfg.save_atomic(&ctx.daemon.config_path) {
        return api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Failed to save config: {err}"),
        );
    }
    Json(build_state_response(&ctx.daemon)).into_response()
}

async fn list_or_search_memory(
    State(ctx): State<RouterCtx>,
    Query(q): Query<MemoryQuery>,
) -> Response {
    let cfg = ctx.daemon.engine.config_snapshot();
    let roots = cfg.resolved_workspace_roots();
    let proj_root = roots.first().map(|p| p.to_string_lossy().into_owned());
    let scope_filter = if q.scope.as_deref() == Some("all") {
        None
    } else {
        proj_root.as_deref()
    };
    let limit = q.limit.unwrap_or(50).clamp(1, 500);

    let items_res: Result<Vec<MemoryItem>, _> = match q
        .q
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(query) => {
            ctx.daemon
                .engine
                .memory_store()
                .query_memories(query, scope_filter, limit, 0.05)
                .await
        }
        None => ctx
            .daemon
            .engine
            .memory_store()
            .list_memories(scope_filter, limit),
    };

    match items_res {
        Ok(items) => Json(json!({
            "count": items.len(),
            "items": items,
        }))
        .into_response(),
        Err(err) => api_error(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    }
}

async fn delete_memory(
    State(ctx): State<RouterCtx>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    match ctx.daemon.engine.memory_store().delete_memory(&id) {
        Ok(deleted) => Json(json!({ "ok": deleted })).into_response(),
        Err(err) => api_error(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    }
}

async fn clear_memory(
    State(ctx): State<RouterCtx>,
    body: Option<Json<ClearMemoryRequest>>,
) -> Response {
    let req = body.map(|b| b.0).unwrap_or_default();
    let cfg = ctx.daemon.engine.config_snapshot();
    let roots = cfg.resolved_workspace_roots();
    let proj_root = roots.first().map(|p| p.to_string_lossy().into_owned());
    let scope_filter = if req.scope.as_deref() == Some("all") {
        None
    } else {
        proj_root.as_deref()
    };

    match ctx.daemon.engine.memory_store().clear_memories(scope_filter) {
        Ok(deleted) => Json(json!({ "ok": true, "deleted": deleted })).into_response(),
        Err(err) => api_error(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    }
}
