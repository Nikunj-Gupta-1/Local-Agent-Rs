use crate::auth::{
    build_session_cookie_header_for, generate_remote_token, is_authenticated_request,
    is_loopback_peer_and_host, require_auth, AuthConfig,
};
use crate::network::{detect_network_info, NetworkInfo};
use crate::presence::{parse_device_label, PresenceRegistry};
use crate::static_web::serve_web_asset;
use crate::v2_routes::{build_v2_routes, spawn_scheduler_loop, V2State};
use async_stream::stream;
use axum::extract::{ConnectInfo, Path as AxumPath, Query, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode, Uri};
use axum::middleware;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, patch, post};
use axum::{Json, Router};
use local_agent_core::agents::engine::AgentEngine;
use local_agent_core::config::{expand_tilde, AppConfig};
use local_agent_core::providers::build_provider;
use local_agent_core::session::{SessionRecord, SessionSummary};
use local_agent_core::skills::{
    delete_user_skill, import_from_github, import_skills_from_dir, sanitize_skill_name,
    CURATED_SKILL_PACKS,
};
use local_agent_core::tools::files::{list_workspace_tree, read_file, stat_file};
use local_agent_core::tools::guard::{strip_windows_verbatim, GuardError};
use local_agent_core::tools::web::web_search;
use local_agent_core::types::{
    AgentEvent, AssistantMode, AttachmentRef, ChatMessage, ClassifierMode, ConnectionTestResult,
    ContextMode, HitlResponse, LocalLockConflict, LocalLockPolicy, MemoryItem, ProviderKind,
    SafetyMode, ScratchpadSnapshot, SessionOverrides, ToolGroup, WebSearchBackend,
};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::convert::Infallible;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};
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
    network: Arc<RwLock<(NetworkInfo, Instant)>>,
    presence: Arc<PresenceRegistry>,
}

#[derive(Debug, Serialize)]
pub struct DaemonStateResponse {
    pub config: AppConfig,
    pub config_path: String,
    pub active_session_id: String,
    pub active_history: Vec<ChatMessage>,
    pub active_timeline_events: Vec<Value>,
    pub is_running: bool,
    pub workspace_root: String,
    pub active_model: String,
    pub context_window: usize,
    pub saved_models: BTreeMap<ProviderKind, Vec<String>>,
    pub scratchpad: ScratchpadSnapshot,
    pub session_overrides: SessionOverrides,
    pub effective_provider: ProviderKind,
    pub effective_assistant_mode: AssistantMode,
    pub effective_context_mode: ContextMode,
    pub effective_critic_enabled: bool,
    pub effective_web_enabled: bool,
    pub local_lock: Option<LocalLockConflict>,
    pub connected_devices_count: usize,
    pub enabled_skills_count: usize,
    pub sessions: Vec<SessionSummary>,
    pub version: String,
}

#[derive(Debug, Deserialize, Default)]
#[serde(default)]
pub struct StateQuery {
    pub session_id: Option<String>,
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
pub struct WebConfigPatch {
    pub enabled: Option<bool>,
    pub backend: Option<WebSearchBackend>,
    pub searxng_url: Option<String>,
    pub gemini_grounding_model: Option<String>,
    pub max_results: Option<usize>,
    pub fetch_timeout_secs: Option<u64>,
    pub max_fetch_chars: Option<usize>,
    pub allow_private_ips: Option<bool>,
}

#[derive(Debug, Deserialize, Default)]
#[serde(default)]
pub struct SkillsConfigPatch {
    pub enabled: Option<bool>,
    pub disabled_skills: Option<Vec<String>>,
    pub max_catalog_entries: Option<usize>,
    pub router_enabled: Option<bool>,
    pub max_injected_skills: Option<usize>,
    pub max_injected_chars: Option<usize>,
    pub light_mode_builtin_only: Option<bool>,
}

#[derive(Debug, Deserialize, Default)]
#[serde(default)]
pub struct VoiceConfigPatch {
    pub enabled: Option<bool>,
    pub worker_url: Option<String>,
    pub stt_backend: Option<String>,
    pub tts_backend: Option<String>,
    pub tts_voice: Option<String>,
    pub tts_speed: Option<f32>,
    pub hands_free_silence_ms: Option<u64>,
    pub auto_speak: Option<bool>,
}

#[derive(Debug, Deserialize, Default)]
#[serde(default)]
pub struct ConfigPatch {
    pub full_config: Option<AppConfig>,
    pub active_provider: Option<ProviderKind>,
    pub assistant_mode: Option<AssistantMode>,
    pub context_mode: Option<ContextMode>,
    pub safety_mode: Option<SafetyMode>,
    pub enable_thinking: Option<bool>,
    pub send_thinking_control: Option<bool>,
    pub critic_enabled: Option<bool>,
    pub light_critic_max_retries: Option<usize>,
    pub planner_enabled: Option<bool>,
    pub classifier_mode: Option<ClassifierMode>,
    #[serde(default, with = "double_option")]
    pub plan_approval: Option<Option<bool>>,
    pub max_subtasks: Option<usize>,
    pub max_turns_direct: Option<usize>,
    pub max_turns_subtask: Option<usize>,
    pub max_subtask_retries: Option<usize>,
    pub auto_summarize_turns: Option<bool>,
    #[serde(default, with = "double_option")]
    pub max_output_tokens_override: Option<Option<usize>>,
    #[serde(default, with = "double_option")]
    pub helper_provider: Option<Option<ProviderKind>>,
    #[serde(default, with = "double_option")]
    pub helper_model: Option<Option<String>>,
    pub create_edit_backups: Option<bool>,
    pub ollama_embeddings: Option<bool>,
    pub command_timeout_secs: Option<u64>,
    pub workspace_root: Option<String>,
    pub local_lock_policy: Option<LocalLockPolicy>,
    pub local_lock_grace_secs: Option<u64>,
    pub web: Option<WebConfigPatch>,
    pub skills: Option<SkillsConfigPatch>,
    pub voice: Option<VoiceConfigPatch>,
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

#[derive(Debug, Deserialize, Default)]
#[serde(default)]
pub struct TestWebSearchRequest {
    pub query: Option<String>,
    pub backend: Option<WebSearchBackend>,
    pub searxng_url: Option<String>,
    pub gemini_grounding_model: Option<String>,
    pub gemini_api_key: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct StartRunRequest {
    pub prompt: String,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub client_id: Option<String>,
    #[serde(default)]
    pub attachments: Vec<AttachmentRef>,
}

#[derive(Debug, Deserialize, Default)]
#[serde(default)]
pub struct SessionTargetBody {
    pub session_id: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct RedirectRequest {
    pub feedback: String,
    #[serde(default)]
    pub session_id: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
#[serde(default)]
pub struct HeartbeatRequest {
    pub client_id: String,
    pub session_id: String,
}

#[derive(Debug, Deserialize, Default)]
#[serde(default)]
pub struct LeaveRequest {
    pub client_id: String,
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
    pub session_id: Option<String>,
    pub max_depth: Option<usize>,
    pub max_nodes: Option<usize>,
}

#[derive(Debug, Deserialize)]
pub struct PreviewQuery {
    pub path: String,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub max_bytes: Option<usize>,
}

#[derive(Debug, Deserialize, Default)]
#[serde(default)]
pub struct BrowseQuery {
    pub path: Option<String>,
    pub session_id: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct SetWorkspaceRootRequest {
    pub path: String,
    #[serde(default)]
    pub session_id: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
#[serde(default)]
pub struct MemoryQuery {
    pub q: Option<String>,
    pub scope: Option<String>,
    pub session_id: Option<String>,
    pub limit: Option<usize>,
}

#[derive(Debug, Deserialize, Default)]
#[serde(default)]
pub struct ClearMemoryRequest {
    pub scope: Option<String>,
    pub session_id: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct ImportSkillRequest {
    pub source: String,
}

#[derive(Debug, Deserialize)]
pub struct ToggleSkillRequest {
    pub enabled: bool,
}

/// Default sidecar router (strict Bearer/cookie auth, no loopback auto-auth).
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
    let network = Arc::new(RwLock::new((opts.network.clone(), Instant::now())));
    let presence = Arc::new(PresenceRegistry::new());
    let v2_state = V2State {
        engine: state.engine.clone(),
        presence: presence.clone(),
        shutdown: state.shutdown.clone(),
    };
    if opts.serve_mode {
        spawn_scheduler_loop(v2_state.clone());
    }
    let ctx = RouterCtx {
        daemon: state,
        opts,
        network,
        presence,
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
        .route("/web/test", post(test_web_search))
        .route("/skills", get(list_skills))
        .route("/skills/import", post(import_skill))
        .route(
            "/skills/{name}",
            get(get_skill).patch(toggle_skill).delete(delete_skill),
        )
        .route("/presence", get(get_presence))
        .route("/presence/heartbeat", post(presence_heartbeat))
        .route("/presence/leave", post(presence_leave))
        .route("/local-lock/release", post(release_local_lock))
        .route("/local-lock/force-stop", post(force_stop_local_lock))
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
        .route("/sessions/{id}/settings", patch(patch_session_settings))
        .route("/sessions/{id}/skills/pin", post(pin_session_skill_route))
        .route("/sessions/{id}/skills/reset", post(reset_session_skills_route))
        .route(
            "/sessions/{id}/skills/dismiss-suggestion",
            post(dismiss_skill_suggestion_route),
        )
        .route("/sessions/{id}/tools/groups", post(pin_session_tool_group_route))
        .route("/sessions/{id}/interrupt", post(interrupt_session_route))
        .route("/sessions/{id}/redirect", post(redirect_session_route))
        .route("/sessions/{id}/events", get(subscribe_session_events_route))
        .route("/workspace/tree", get(workspace_tree))
        .route("/workspace/preview", get(workspace_preview))
        .route("/workspace/browse", get(workspace_browse))
        .route("/workspace/root", post(set_workspace_root))
        .route("/memory", get(list_or_search_memory))
        .route("/memory/{id}", delete(delete_memory))
        .route("/memory/clear", post(clear_memory))
        .layer(middleware::from_fn_with_state(auth.clone(), require_auth));

    let v1 = public_auth.merge(protected_v1);
    let v2_protected = build_v2_routes(v2_state)
        .layer(middleware::from_fn_with_state(auth, require_auth));

    Router::new()
        .nest("/v1", v1)
        .fallback(serve_static_fallback)
        .with_state(ctx)
        .nest("/v1", v2_protected)
}

async fn serve_static_fallback(State(ctx): State<RouterCtx>, uri: Uri) -> Response {
    serve_web_asset(ctx.opts.web_dir.as_deref(), uri).await
}

fn build_state_response_for(ctx: &RouterCtx, session_id: Option<&str>) -> DaemonStateResponse {
    let global_cfg = ctx.daemon.engine.config_snapshot();
    let sid = session_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .unwrap_or_else(|| ctx.daemon.engine.active_session_id());

    let view = ctx.daemon.engine.session_state_view(&sid);
    let mut saved_models = BTreeMap::new();
    for kind in ProviderKind::ALL {
        saved_models.insert(kind, global_cfg.saved_models(kind, &[]));
    }

    let local_lock = ctx
        .presence
        .current_local_lock(global_cfg.server.local_lock_policy);
    let connected_devices_count = ctx.presence.connected_device_count();
    let skills = ctx.daemon.engine.discover_skills(Some(&sid));
    let enabled_skills_count = skills
        .effective_active_skills(
            view.effective_config.assistant_mode,
            &view.effective_config.skills,
            &view.overrides,
        )
        .len();

    DaemonStateResponse {
        active_session_id: view.session_id,
        active_history: view.history,
        active_timeline_events: view.timeline_events,
        is_running: view.is_running,
        workspace_root: view.workspace_root,
        active_model: view.active_model,
        context_window: view.context_window,
        saved_models,
        scratchpad: view.scratchpad,
        session_overrides: view.overrides,
        effective_provider: view.effective_config.active_provider,
        effective_assistant_mode: view.effective_config.assistant_mode,
        effective_context_mode: view.effective_config.context_mode,
        effective_critic_enabled: if view.effective_config.assistant_mode == AssistantMode::Deep {
            true
        } else {
            view.effective_config.agents.critic_enabled
        },
        effective_web_enabled: view.effective_config.web.enabled,
        local_lock,
        connected_devices_count,
        enabled_skills_count,
        sessions: ctx.daemon.engine.list_sessions(50),
        config: global_cfg,
        config_path: ctx.daemon.config_path.to_string_lossy().into_owned(),
        version: env!("CARGO_PKG_VERSION").to_string(),
    }
}

async fn current_network_info(ctx: &RouterCtx) -> NetworkInfo {
    let (cached, updated_at) = ctx
        .network
        .read()
        .map(|g| g.clone())
        .unwrap_or_else(|_| (ctx.opts.network.clone(), Instant::now()));

    // Phase 0 fix: 60s TTL cache so machines without Tailscale don't spawn subprocesses on every request
    if updated_at.elapsed() < Duration::from_secs(60) {
        return cached;
    }

    if let Ok(fresh) = tokio::task::spawn_blocking(detect_network_info).await {
        if let Ok(mut guard) = ctx.network.write() {
            *guard = (fresh.clone(), Instant::now());
        }
        return fresh;
    }

    cached
}

fn percent_encode_query_value(val: &str) -> String {
    let mut url = url::Url::parse("http://placeholder.local/").expect("valid placeholder url");
    url.query_pairs_mut().append_pair("k", val);
    url.query()
        .and_then(|q| q.strip_prefix("k="))
        .unwrap_or(val)
        .to_string()
}

fn build_server_info_json(ctx: &RouterCtx, net: &NetworkInfo) -> Value {
    let port = ctx.opts.port;
    let token = ctx.opts.auth.current_token();
    let encoded_token = percent_encode_query_value(&token);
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
    let pair_url = format!("{pair_base}/?pair={encoded_token}");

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
    headers: HeaderMap,
    Json(req): Json<AuthLoginRequest>,
) -> Response {
    let candidate = req.token.trim();
    if !ctx.opts.auth.matches(candidate) {
        return api_error(StatusCode::UNAUTHORIZED, "Invalid access token");
    }
    let cookie = build_session_cookie_header_for(&headers, candidate, 60 * 60 * 24 * 30);
    let mut resp = Json(json!({ "ok": true })).into_response();
    if let Ok(val) = HeaderValue::from_str(&cookie) {
        resp.headers_mut().insert(header::SET_COOKIE, val);
    }
    resp
}

async fn auth_logout(headers: HeaderMap) -> Response {
    let cookie = build_session_cookie_header_for(&headers, "", 0);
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

async fn get_state(
    State(ctx): State<RouterCtx>,
    Query(q): Query<StateQuery>,
) -> Json<DaemonStateResponse> {
    Json(build_state_response_for(&ctx, q.session_id.as_deref()))
}

async fn server_info(State(ctx): State<RouterCtx>) -> Json<Value> {
    let net = current_network_info(&ctx).await;
    Json(build_server_info_json(&ctx, &net))
}

async fn rotate_token(
    State(ctx): State<RouterCtx>,
    headers: HeaderMap,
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
        Some(t)
            if !t
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '~' | '-')) =>
        {
            return api_error(
                StatusCode::BAD_REQUEST,
                "Custom access token may only contain letters, digits, and . _ ~ -",
            );
        }
        Some(t) => t,
        None => generate_remote_token(),
    };

    // Phase 0 Fix: serialize config RMW + save BEFORE swapping runtime auth token!
    {
        let cfg_lock = ctx.daemon.engine.config_lock();
        let _guard = cfg_lock.lock().expect("config save mutex");
        let mut cfg = ctx.daemon.engine.config_snapshot();
        cfg.server.access_token = next_token.clone();
        if let Err(err) = cfg.save_atomic(&ctx.daemon.config_path) {
            return api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("Failed to persist new token: {err}"),
            );
        }
        ctx.daemon.engine.update_config(cfg);
        ctx.opts.auth.set_token(next_token.clone());
    }

    let cookie = build_session_cookie_header_for(&headers, &next_token, 60 * 60 * 24 * 30);
    let net = current_network_info(&ctx).await;
    let mut resp = Json(build_server_info_json(&ctx, &net)).into_response();
    if let Ok(val) = HeaderValue::from_str(&cookie) {
        resp.headers_mut().insert(header::SET_COOKIE, val);
    }
    resp
}

async fn shutdown_daemon(State(ctx): State<RouterCtx>) -> Json<Value> {
    ctx.daemon.engine.interrupt_all();
    let cancel = ctx.daemon.shutdown.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(150)).await;
        cancel.cancel();
    });
    Json(json!({ "ok": true, "message": "Daemon shutting down cleanly." }))
}

async fn patch_config(
    State(ctx): State<RouterCtx>,
    Json(patch): Json<ConfigPatch>,
) -> Response {
    let cfg_lock = ctx.daemon.engine.config_lock();
    let _guard = cfg_lock.lock().expect("config save mutex");

    let mut cfg = if let Some(mut full) = patch.full_config {
        // Keep runtime auth token authoritative
        full.server.access_token = ctx.opts.auth.current_token();
        full
    } else {
        ctx.daemon.engine.config_snapshot()
    };

    if let Some(p) = patch.active_provider {
        cfg.active_provider = p;
    }
    if let Some(am) = patch.assistant_mode {
        cfg.assistant_mode = am;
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
    if let Some(v) = patch.light_critic_max_retries {
        cfg.agents.light_critic_max_retries = v.min(50);
    }
    if let Some(v) = patch.planner_enabled {
        cfg.agents.planner_enabled = v;
    }
    if let Some(v) = patch.classifier_mode {
        cfg.agents.classifier_mode = v;
        if patch.assistant_mode.is_none() && v == ClassifierMode::AlwaysPlan {
            cfg.assistant_mode = AssistantMode::Deep;
        }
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
        cfg.agents.max_subtask_retries = v.min(50);
    }
    if let Some(v) = patch.auto_summarize_turns {
        cfg.agents.auto_summarize_turns = v;
    }
    if let Some(v) = patch.max_output_tokens_override {
        cfg.agents.max_output_tokens_override = v.filter(|&n| n >= 256).map(|n| n.min(65_536));
    }
    if let Some(v) = patch.ollama_embeddings {
        cfg.agents.ollama_embeddings = v;
    }
    if let Some(v) = patch.command_timeout_secs {
        cfg.workspace.command_timeout_secs = v.clamp(1, 600);
    }
    if let Some(p) = patch.local_lock_policy {
        cfg.server.local_lock_policy = p;
    }
    if let Some(secs) = patch.local_lock_grace_secs {
        cfg.server.local_lock_grace_secs = secs.min(3_600);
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

    if let Some(vp) = patch.voice {
        if let Some(v) = vp.enabled {
            cfg.voice.enabled = v;
        }
        if let Some(u) = vp.worker_url {
            cfg.voice.worker_url = u.trim().to_string();
        }
        if let Some(b) = vp.stt_backend {
            cfg.voice.stt_backend = b.trim().to_string();
        }
        if let Some(b) = vp.tts_backend {
            cfg.voice.tts_backend = b.trim().to_string();
        }
        if let Some(v) = vp.tts_voice {
            cfg.voice.tts_voice = v.trim().to_string();
        }
        if let Some(sp) = vp.tts_speed {
            cfg.voice.tts_speed = sp.clamp(0.6, 1.8);
        }
        if let Some(ms) = vp.hands_free_silence_ms {
            cfg.voice.hands_free_silence_ms = ms.clamp(400, 5_000);
        }
        if let Some(v) = vp.auto_speak {
            cfg.voice.auto_speak = v;
        }
    }

    if let Some(wp) = patch.web {
        if let Some(v) = wp.enabled {
            cfg.web.enabled = v;
        }
        if let Some(b) = wp.backend {
            cfg.web.backend = b;
        }
        if let Some(u) = wp.searxng_url {
            cfg.web.searxng_url = u.trim().trim_end_matches('/').to_string();
        }
        if let Some(m) = wp.gemini_grounding_model {
            let trimmed = m.trim();
            if !trimmed.is_empty() {
                cfg.web.gemini_grounding_model = trimmed.to_string();
            }
        }
        if let Some(mr) = wp.max_results {
            cfg.web.max_results = mr.clamp(1, 12);
        }
        if let Some(t) = wp.fetch_timeout_secs {
            cfg.web.fetch_timeout_secs = t.clamp(5, 60);
        }
        if let Some(mc) = wp.max_fetch_chars {
            cfg.web.max_fetch_chars = mc.clamp(1_000, 60_000);
        }
        if let Some(a) = wp.allow_private_ips {
            cfg.web.allow_private_ips = a;
        }
    }

    if let Some(hp) = patch.helper_provider {
        cfg.agents.helper_provider = hp;
    }
    if let Some(hm) = patch.helper_model {
        cfg.agents.helper_model = hm.and_then(|s| {
            let t = s.trim().to_string();
            if t.is_empty() { None } else { Some(t) }
        });
    }
    if let Some(bak) = patch.create_edit_backups {
        cfg.agents.create_edit_backups = bak;
    }

    if let Some(sp) = patch.skills {
        if let Some(v) = sp.enabled {
            cfg.skills.enabled = v;
        }
        if let Some(d) = sp.disabled_skills {
            cfg.skills.disabled_skills = d.into_iter().map(|s| sanitize_skill_name(&s)).collect();
        }
        if let Some(c) = sp.max_catalog_entries {
            cfg.skills.max_catalog_entries = c.clamp(1, 64);
        }
        if let Some(r) = sp.router_enabled {
            cfg.skills.router_enabled = r;
        }
        if let Some(mi) = sp.max_injected_skills {
            cfg.skills.max_injected_skills = mi.clamp(1, 3);
        }
        if let Some(mc) = sp.max_injected_chars {
            cfg.skills.max_injected_chars = mc.clamp(2_000, 32_000);
        }
        if let Some(lb) = sp.light_mode_builtin_only {
            cfg.skills.light_mode_builtin_only = lb;
        }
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
    if let Err(err) = cfg.save_atomic(&ctx.daemon.config_path) {
        return api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Failed to save config: {err}"),
        );
    }
    ctx.daemon.engine.update_config(cfg);

    Json(build_state_response_for(&ctx, None)).into_response()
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

async fn test_web_search(
    State(ctx): State<RouterCtx>,
    Json(req): Json<TestWebSearchRequest>,
) -> Json<Value> {
    let cfg = ctx.daemon.engine.config_snapshot();
    let mut web_cfg = cfg.web.clone();
    web_cfg.enabled = true;
    if let Some(b) = req.backend {
        web_cfg.backend = b;
    }
    if let Some(u) = req.searxng_url.filter(|s| !s.trim().is_empty()) {
        web_cfg.searxng_url = u.trim().trim_end_matches('/').to_string();
    }
    if let Some(m) = req.gemini_grounding_model.filter(|s| !s.trim().is_empty()) {
        web_cfg.gemini_grounding_model = m.trim().to_string();
    }
    let gemini_key = req
        .gemini_api_key
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| cfg.resolved_api_key(ProviderKind::Gemini));
    let query = req
        .query
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "Rust programming language".to_string());
    let start = Instant::now();
    let mut res = web_search(&query, Some(3), &web_cfg, &gemini_key, &CancellationToken::new()).await;
    if let Some(obj) = res.as_object_mut() {
        obj.insert("latency_ms".to_string(), json!(start.elapsed().as_millis() as u64));
    }
    Json(res)
}

// ── Skills & Session Capability Router Management Endpoints ──

#[derive(Debug, Deserialize)]
struct PinSkillRequest {
    name: String,
    mode: String, // "on" | "off" | "auto"
}

#[derive(Debug, Deserialize)]
struct PinToolGroupRequest {
    group: String,
    mode: String, // "on" | "off" | "auto"
}

#[derive(Debug, Deserialize)]
struct DismissSuggestionRequest {
    suggested_name: String,
}

fn build_skills_payload(ctx: &RouterCtx, session_id: Option<&str>) -> Value {
    let sid = session_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .unwrap_or_else(|| ctx.daemon.engine.active_session_id());
    let view = ctx.daemon.engine.session_state_view(&sid);
    let eff = &view.effective_config;
    let ov = &view.overrides;
    let reg = ctx.daemon.engine.discover_skills(Some(&sid));

    let skills: Vec<Value> = reg
        .list_summaries()
        .into_iter()
        .map(|s| {
            let act = reg.activation_state_for(&s.name, eff.assistant_mode, &eff.skills, ov);
            json!({
                "name": s.name,
                "description": s.description,
                "source": s.source,
                "category": s.category,
                "path": s.path,
                "enabled": s.enabled,
                "has_scripts": s.has_scripts,
                "has_references": s.has_references,
                "activation_state": act,
            })
        })
        .collect();

    let tool_groups: Vec<Value> = ToolGroup::ALL
        .iter()
        .map(|&g| {
            let state = if ov.pinned_tool_groups_off.contains(&g) {
                "pinned_off"
            } else if ov.pinned_tool_groups_on.contains(&g) {
                "pinned_on"
            } else if eff.assistant_mode == AssistantMode::Deep
                && ov.active_tool_groups.contains(&g)
            {
                "router_on"
            } else {
                "off"
            };
            json!({
                "id": g.as_str(),
                "label": g.label(),
                "description": g.description(),
                "state": state,
            })
        })
        .collect();

    let suggestions: Vec<_> = ov
        .missing_skill_suggestions
        .iter()
        .filter(|s| !s.dismissed)
        .cloned()
        .collect();

    json!({
        "ok": true,
        "session_id": sid,
        "assistant_mode": eff.assistant_mode,
        "enabled": eff.skills.enabled,
        "router_enabled": ov.skill_router_enabled.unwrap_or(eff.skills.router_enabled),
        "light_mode_builtin_only": eff.skills.light_mode_builtin_only,
        "skills_dir": eff.resolved_skills_dir().to_string_lossy(),
        "skills": skills,
        "tool_groups": tool_groups,
        "missing_skill_suggestions": suggestions,
        "curated_packs": CURATED_SKILL_PACKS,
    })
}

async fn list_skills(
    State(ctx): State<RouterCtx>,
    Query(q): Query<StateQuery>,
) -> Json<Value> {
    Json(build_skills_payload(&ctx, q.session_id.as_deref()))
}

async fn get_skill(
    State(ctx): State<RouterCtx>,
    AxumPath(name): AxumPath<String>,
    Query(q): Query<StateQuery>,
) -> Response {
    let reg = ctx.daemon.engine.discover_skills(q.session_id.as_deref());
    match reg.get_detail(&name) {
        Some(detail) => Json(json!({ "ok": true, "skill": detail })).into_response(),
        None => api_error(StatusCode::NOT_FOUND, format!("Skill '{name}' not found")),
    }
}

async fn import_skill(
    State(ctx): State<RouterCtx>,
    Query(q): Query<StateQuery>,
    Json(req): Json<ImportSkillRequest>,
) -> Response {
    let src = req.source.trim().to_string();
    if src.is_empty() {
        return api_error(StatusCode::BAD_REQUEST, "Skill source URL or local path cannot be empty");
    }
    let skills_dir = ctx.daemon.engine.config_snapshot().resolved_skills_dir();
    let expanded = expand_tilde(Path::new(&src));

    let res = if expanded.is_dir() {
        let dest = skills_dir.clone();
        tokio::task::spawn_blocking(move || import_skills_from_dir(&expanded, &dest))
            .await
            .unwrap_or_else(|e| Err(e.to_string()))
    } else {
        import_from_github(&src, &skills_dir).await
    };

    match res {
        Ok(imported) => {
            let mut payload = build_skills_payload(&ctx, q.session_id.as_deref());
            if let Some(obj) = payload.as_object_mut() {
                obj.insert("imported_count".to_string(), json!(imported.len()));
                obj.insert("imported".to_string(), json!(imported));
                obj.insert("auto_disabled_count".to_string(), json!(0));
            }
            Json(payload).into_response()
        }
        Err(err) => api_error(StatusCode::BAD_REQUEST, err),
    }
}

async fn toggle_skill(
    State(ctx): State<RouterCtx>,
    AxumPath(name): AxumPath<String>,
    Query(q): Query<StateQuery>,
    Json(req): Json<ToggleSkillRequest>,
) -> Response {
    let key = sanitize_skill_name(&name);
    if key.is_empty() {
        return api_error(StatusCode::BAD_REQUEST, "Invalid skill name");
    }
    let cfg_lock = ctx.daemon.engine.config_lock();
    let _guard = cfg_lock.lock().expect("config save mutex");
    let mut cfg = ctx.daemon.engine.config_snapshot();
    if req.enabled {
        cfg.skills.disabled_skills.retain(|s| s != &key);
    } else if !cfg.skills.disabled_skills.contains(&key) {
        cfg.skills.disabled_skills.push(key);
    }
    if let Err(err) = cfg.save_atomic(&ctx.daemon.config_path) {
        return api_error(StatusCode::INTERNAL_SERVER_ERROR, err.to_string());
    }
    ctx.daemon.engine.update_config(cfg);
    Json(build_skills_payload(&ctx, q.session_id.as_deref())).into_response()
}

async fn delete_skill(
    State(ctx): State<RouterCtx>,
    AxumPath(name): AxumPath<String>,
    Query(q): Query<StateQuery>,
) -> Response {
    let skills_dir = ctx.daemon.engine.config_snapshot().resolved_skills_dir();
    match delete_user_skill(&name, &skills_dir) {
        Ok(true) => Json(build_skills_payload(&ctx, q.session_id.as_deref())).into_response(),
        Ok(false) => api_error(StatusCode::NOT_FOUND, format!("Skill '{name}' not found")),
        Err(err) => api_error(StatusCode::BAD_REQUEST, err),
    }
}

async fn pin_session_skill_route(
    State(ctx): State<RouterCtx>,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<PinSkillRequest>,
) -> Response {
    match ctx.daemon.engine.pin_session_skill(&id, &req.name, &req.mode) {
        Ok(_) => Json(build_skills_payload(&ctx, Some(&id))).into_response(),
        Err(err) => api_error(StatusCode::BAD_REQUEST, err),
    }
}

async fn reset_session_skills_route(
    State(ctx): State<RouterCtx>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    match ctx.daemon.engine.reset_session_capabilities(&id) {
        Ok(_) => Json(build_skills_payload(&ctx, Some(&id))).into_response(),
        Err(err) => api_error(StatusCode::BAD_REQUEST, err),
    }
}

async fn pin_session_tool_group_route(
    State(ctx): State<RouterCtx>,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<PinToolGroupRequest>,
) -> Response {
    let Some(group) = ToolGroup::parse_lossy(&req.group) else {
        return api_error(StatusCode::BAD_REQUEST, format!("Unknown tool group '{}'", req.group));
    };
    match ctx.daemon.engine.pin_session_tool_group(&id, group, &req.mode) {
        Ok(_) => Json(build_skills_payload(&ctx, Some(&id))).into_response(),
        Err(err) => api_error(StatusCode::BAD_REQUEST, err),
    }
}

async fn dismiss_skill_suggestion_route(
    State(ctx): State<RouterCtx>,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<DismissSuggestionRequest>,
) -> Response {
    match ctx
        .daemon
        .engine
        .dismiss_skill_suggestion(&id, &req.suggested_name)
    {
        Ok(_) => Json(build_skills_payload(&ctx, Some(&id))).into_response(),
        Err(err) => api_error(StatusCode::BAD_REQUEST, err),
    }
}

// ── Multi-Device Presence & Local Lock Master Controls ──

async fn presence_heartbeat(
    State(ctx): State<RouterCtx>,
    headers: HeaderMap,
    extensions: axum::http::Extensions,
    Json(req): Json<HeartbeatRequest>,
) -> Json<Value> {
    let peer_addr = extensions.get::<ConnectInfo<SocketAddr>>().map(|c| c.0);
    let cfg = ctx.daemon.engine.config_snapshot();
    let ua = headers.get(header::USER_AGENT).and_then(|v| v.to_str().ok());
    let sid = if req.session_id.trim().is_empty() {
        ctx.daemon.engine.active_session_id()
    } else {
        req.session_id
    };
    ctx.presence.heartbeat(
        &req.client_id,
        peer_addr,
        ua,
        &sid,
        cfg.server.local_lock_policy,
    );
    let snap = ctx.presence.snapshot(
        &ctx.daemon.engine,
        cfg.server.local_lock_policy,
        cfg.server.local_lock_grace_secs,
    );
    Json(json!({
        "ok": true,
        "local_lock": snap.local_lock,
        "connected_devices_count": snap.devices.len(),
        "running_sessions_count": snap.running_sessions.len(),
    }))
}

async fn presence_leave(
    State(ctx): State<RouterCtx>,
    body: axum::body::Bytes,
) -> Json<Value> {
    // Supports both application/json and navigator.sendBeacon text/plain payloads
    if let Ok(req) = serde_json::from_slice::<LeaveRequest>(&body) {
        let cfg = ctx.daemon.engine.config_snapshot();
        ctx.presence.leave(&req.client_id, cfg.server.local_lock_policy);
    }
    Json(json!({ "ok": true }))
}

async fn get_presence(State(ctx): State<RouterCtx>) -> Json<Value> {
    let cfg = ctx.daemon.engine.config_snapshot();
    let snap = ctx.presence.snapshot(
        &ctx.daemon.engine,
        cfg.server.local_lock_policy,
        cfg.server.local_lock_grace_secs,
    );
    Json(json!({ "ok": true, "presence": snap }))
}

async fn release_local_lock(State(ctx): State<RouterCtx>) -> Json<Value> {
    let released = ctx.presence.release_local_lock();
    Json(json!({ "ok": true, "released": released }))
}

async fn force_stop_local_lock(State(ctx): State<RouterCtx>) -> Json<Value> {
    let stopped_session = ctx.presence.force_stop_local_lock(&ctx.daemon.engine);
    Json(json!({
        "ok": true,
        "stopped_session_id": stopped_session,
    }))
}

// ── Streaming Runs, Reconnectable Events & Session Isolation ──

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
        AgentEvent::ArtifactUpdated { .. } => "artifact_updated",
        AgentEvent::UserSteered { .. } => "user_steered",
        AgentEvent::UserNotification { .. } => "user_notification",
        AgentEvent::AgentMessage { .. } => "agent_message",
        AgentEvent::SubtaskEvaluated { .. } => "subtask_evaluated",
        AgentEvent::ScratchpadUpdated { .. } => "scratchpad_updated",
        AgentEvent::ContextCompacted { .. } => "context_compacted",
        AgentEvent::SkillLoaded { .. } => "skill_loaded",
        AgentEvent::CapabilitiesRouted { .. } => "capabilities_routed",
        AgentEvent::Interrupted { .. } => "interrupted",
        AgentEvent::Error { .. } => "error",
        AgentEvent::Complete { .. } => "complete",
    }
}

async fn start_run(
    State(ctx): State<RouterCtx>,
    headers: HeaderMap,
    extensions: axum::http::Extensions,
    Json(req): Json<StartRunRequest>,
) -> Response {
    if req.prompt.trim().is_empty() {
        return api_error(StatusCode::BAD_REQUEST, "Prompt cannot be empty");
    }

    let peer_addr = extensions.get::<ConnectInfo<SocketAddr>>().map(|c| c.0);
    let sid = req
        .session_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .unwrap_or_else(|| ctx.daemon.engine.active_session_id());

    let eff_cfg = ctx.daemon.engine.effective_session_config(&sid);
    let provider_kind = eff_cfg.active_provider;
    let model_name = eff_cfg.provider_settings(provider_kind).model.clone();
    let policy = eff_cfg.server.local_lock_policy;

    let ua = headers.get(header::USER_AGENT).and_then(|v| v.to_str().ok());
    let device_label = parse_device_label(peer_addr, ua);
    if let Some(ref cid) = req.client_id {
        ctx.presence
            .heartbeat(cid, peer_addr, ua, &sid, policy);
    }

    // Cloud providers (Gemini, OpenRouter) run concurrently across sessions.
    // Local providers (Ollama, LM Studio, Magnitude) acquire LocalGpuLock -> 409 Conflict if busy.
    let on_finish: Option<Box<dyn FnOnce() + Send>> = if provider_kind.is_local() {
        let session_title = ctx
            .daemon
            .engine
            .session_store()
            .get_session(&sid)
            .ok()
            .flatten()
            .map(|r| r.summary.title)
            .unwrap_or_else(|| "Active Session".to_string());
        match ctx.presence.try_acquire_local_lock(
            &sid,
            &session_title,
            req.client_id.as_deref(),
            &device_label,
            provider_kind,
            &model_name,
            policy,
        ) {
            Ok(lock_token) => {
                let pres = ctx.presence.clone();
                let engine_ref = ctx.daemon.engine.clone();
                let sid_clone = sid.clone();
                Some(Box::new(move || {
                    let latest_cfg = engine_ref.config_snapshot();
                    pres.mark_local_run_finished(
                        &sid_clone,
                        &lock_token,
                        latest_cfg.server.local_lock_policy,
                        latest_cfg.server.local_lock_grace_secs,
                    );
                }))
            }
            Err(conflict) => {
                return (
                    StatusCode::CONFLICT,
                    Json(json!({
                        "ok": false,
                        "code": "local_model_busy",
                        "error": format!(
                            "Local model ({}) is currently in use by '{}' ({}).",
                            conflict.model, conflict.session_title, conflict.device_label
                        ),
                        "lock": conflict,
                    })),
                )
                    .into_response();
            }
        }
    } else {
        None
    };

    let (_run_id, mut rx) = ctx
        .daemon
        .engine
        .start_run_for_session_with_options(&sid, req.prompt, req.attachments, false, on_finish);

    let sse_stream = stream! {
        while let Some(ev) = rx.recv().await {
            let ev_name = event_type_name(&ev);
            if let Ok(json_str) = serde_json::to_string(&ev) {
                yield Ok::<Event, Infallible>(Event::default().event(ev_name).data(json_str));
            }
        }
    };

    sse_response(sse_stream)
}

/// Mobile/tab-refresh reconnectable SSE stream for an already-running session.
async fn subscribe_session_events_route(
    State(ctx): State<RouterCtx>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let Some((_run_id, replay, mut bcast_rx)) = ctx.daemon.engine.subscribe_session_events(&id) else {
        return api_error(
            StatusCode::NOT_FOUND,
            format!("Session '{id}' has no active run."),
        );
    };

    let sse_stream = stream! {
        for ev in replay {
            let ev_name = event_type_name(&ev);
            let done = matches!(ev, AgentEvent::Complete { .. } | AgentEvent::Interrupted { .. } | AgentEvent::Error { .. });
            if let Ok(json_str) = serde_json::to_string(&ev) {
                yield Ok::<Event, Infallible>(Event::default().event(ev_name).data(json_str));
            }
            if done {
                return;
            }
        }
        loop {
            match bcast_rx.recv().await {
                Ok(ev) => {
                    let ev_name = event_type_name(&ev);
                    let done = matches!(ev, AgentEvent::Complete { .. } | AgentEvent::Interrupted { .. } | AgentEvent::Error { .. });
                    if let Ok(json_str) = serde_json::to_string(&ev) {
                        yield Ok::<Event, Infallible>(Event::default().event(ev_name).data(json_str));
                    }
                    if done {
                        break;
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
    };

    sse_response(sse_stream)
}

fn sse_response<S>(sse_stream: S) -> Response
where
    S: futures_util::Stream<Item = Result<Event, Infallible>> + Send + 'static,
{
    let mut resp = Sse::new(sse_stream)
        .keep_alive(KeepAlive::default())
        .into_response();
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

async fn interrupt_run(
    State(ctx): State<RouterCtx>,
    body: Option<Json<SessionTargetBody>>,
) -> Json<Value> {
    if let Some(sid) = body
        .and_then(|b| b.0.session_id)
        .filter(|s| !s.trim().is_empty())
    {
        ctx.daemon.engine.interrupt_session(&sid);
    } else {
        ctx.daemon.engine.interrupt();
    }
    Json(json!({ "ok": true }))
}

async fn interrupt_session_route(
    State(ctx): State<RouterCtx>,
    AxumPath(id): AxumPath<String>,
) -> Json<Value> {
    ctx.daemon.engine.interrupt_session(&id);
    Json(json!({ "ok": true, "session_id": id }))
}

async fn redirect_run(
    State(ctx): State<RouterCtx>,
    Json(req): Json<RedirectRequest>,
) -> Response {
    if req.feedback.trim().is_empty() {
        return api_error(StatusCode::BAD_REQUEST, "Redirect feedback cannot be empty");
    }
    if let Some(sid) = req.session_id.filter(|s| !s.trim().is_empty()) {
        ctx.daemon.engine.redirect_session(&sid, &req.feedback);
    } else {
        ctx.daemon.engine.redirect(&req.feedback);
    }
    Json(json!({ "ok": true })).into_response()
}

async fn redirect_session_route(
    State(ctx): State<RouterCtx>,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<RedirectRequest>,
) -> Response {
    if req.feedback.trim().is_empty() {
        return api_error(StatusCode::BAD_REQUEST, "Redirect feedback cannot be empty");
    }
    ctx.daemon.engine.redirect_session(&id, &req.feedback);
    Json(json!({ "ok": true, "session_id": id })).into_response()
}

async fn patch_session_settings(
    State(ctx): State<RouterCtx>,
    AxumPath(id): AxumPath<String>,
    Json(patch): Json<SessionOverrides>,
) -> Response {
    match ctx.daemon.engine.update_session_overrides(&id, patch) {
        Ok(_) => {
            let view = ctx.daemon.engine.session_state_view(&id);
            if !view.effective_config.active_provider.is_local() && !view.is_running {
                ctx.presence.release_local_lock_if_held_by(&id);
            }
            Json(build_state_response_for(&ctx, Some(&id))).into_response()
        }
        Err(err) => api_error(StatusCode::BAD_REQUEST, err),
    }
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
    let ws = match req.workspace_root.filter(|s| !s.trim().is_empty()) {
        Some(raw) => {
            let expanded = expand_tilde(Path::new(raw.trim()));
            if !expanded.is_dir() {
                return api_error(
                    StatusCode::BAD_REQUEST,
                    format!("Workspace directory does not exist: {}", expanded.display()),
                );
            }
            std::fs::canonicalize(&expanded)
                .map(strip_windows_verbatim)
                .unwrap_or(expanded)
                .to_string_lossy()
                .into_owned()
        }
        None => ctx
            .daemon
            .engine
            .config_snapshot()
            .resolved_workspace_roots()
            .first()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|| ".".to_string()),
    };

    match ctx
        .daemon
        .engine
        .session_store()
        .create_session(req.title.as_deref(), &ws)
    {
        Ok(summary) => {
            // Hydrate runtime without interrupting other devices' active sessions!
            ctx.daemon.engine.ensure_session_runtime(&summary.id);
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
    // Hydrate runtime without interrupting other devices' active sessions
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
    // Release local GPU lock if this session held it, then interrupt & delete atomically
    ctx.presence.release_local_lock_if_held_by(&id);
    let deleted = ctx.daemon.engine.delete_session_clean(&id);
    ctx.presence.release_local_lock_if_held_by(&id);
    if !deleted {
        return api_error(StatusCode::NOT_FOUND, format!("Session '{id}' not found"));
    }
    Json(json!({
        "ok": true,
        "active_session_id": ctx.daemon.engine.active_session_id(),
    }))
    .into_response()
}

// ── Blocking-Safe Workspace & Memory Endpoints ──

async fn workspace_tree(
    State(ctx): State<RouterCtx>,
    Query(q): Query<TreeQuery>,
) -> Response {
    let eff_cfg = match q.session_id.as_deref().filter(|s| !s.trim().is_empty()) {
        Some(sid) => ctx.daemon.engine.effective_session_config(sid),
        None => ctx.daemon.engine.config_snapshot(),
    };
    let roots = eff_cfg.resolved_workspace_roots();
    let root_str = q.root.unwrap_or_else(|| {
        roots
            .first()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|| ".".to_string())
    });
    let max_depth = q.max_depth.unwrap_or(4).clamp(1, 10);
    let max_nodes = q.max_nodes.unwrap_or(500).clamp(10, 5_000);
    let root_ret = root_str.clone();

    match tokio::task::spawn_blocking(move || {
        list_workspace_tree(&root_str, &roots, max_depth, max_nodes)
    })
    .await
    {
        Ok(Ok(nodes)) => Json(json!({
            "root": root_ret,
            "nodes": nodes,
        }))
        .into_response(),
        Ok(Err(err)) => guard_err_response(err),
        Err(err) => api_error(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    }
}

async fn workspace_preview(
    State(ctx): State<RouterCtx>,
    Query(q): Query<PreviewQuery>,
) -> Response {
    let eff_cfg = match q.session_id.as_deref().filter(|s| !s.trim().is_empty()) {
        Some(sid) => ctx.daemon.engine.effective_session_config(sid),
        None => ctx.daemon.engine.config_snapshot(),
    };
    let roots = eff_cfg.resolved_workspace_roots();
    let max_bytes = q.max_bytes.unwrap_or(65_536).clamp(1, 512_000);
    let path = q.path;

    match tokio::task::spawn_blocking(move || {
        let mut file_res = read_file(&path, &roots, max_bytes)?;
        if let Ok(stat) = stat_file(&path, &roots)
            && let Some(obj) = file_res.as_object_mut()
        {
            for key in [
                "size_bytes",
                "modified",
                "total_lines",
                "word_count",
                "suffix",
                "is_dir",
            ] {
                if let Some(val) = stat.get(key) {
                    obj.insert(key.to_string(), val.clone());
                }
            }
        }
        Ok::<Value, GuardError>(file_res)
    })
    .await
    {
        Ok(Ok(file_res)) => Json(file_res).into_response(),
        Ok(Err(err)) => guard_err_response(err),
        Err(err) => api_error(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    }
}

async fn workspace_browse(
    State(ctx): State<RouterCtx>,
    Query(q): Query<BrowseQuery>,
) -> Response {
    let eff_cfg = match q.session_id.as_deref().filter(|s| !s.trim().is_empty()) {
        Some(sid) => ctx.daemon.engine.effective_session_config(sid),
        None => ctx.daemon.engine.config_snapshot(),
    };
    let current_ws = eff_cfg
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
        .unwrap_or(current_ws);

    // Phase 0 Fix: run all synchronous filesystem browsing off the Tokio worker pool
    let res = tokio::task::spawn_blocking(move || {
        let target = std::fs::canonicalize(&requested)
            .map(strip_windows_verbatim)
            .unwrap_or(requested);

        if !target.is_dir() {
            return Err(format!("Directory does not exist: {}", target.display()));
        }

        let mut dirs: Vec<Value> = Vec::new();
        if let Ok(rd) = std::fs::read_dir(&target) {
            let mut children: Vec<PathBuf> = rd
                .flatten()
                .filter_map(|e| {
                    let ft = e.file_type().ok()?;
                    if ft.is_dir() {
                        Some(e.path())
                    } else {
                        None
                    }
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
            // Only probe common local drives C..G to avoid stalling on offline mapped network drives
            for letter in *b"CDEFG" {
                let drive = format!("{}:\\", letter as char);
                if Path::new(&drive).is_dir() {
                    shortcuts.push(
                        json!({"label": format!("{}: Drive", letter as char), "path": drive}),
                    );
                }
            }
        }

        #[cfg(target_os = "macos")]
        {
            if let Ok(vols) = std::fs::read_dir("/Volumes") {
                let mut mounts: Vec<(String, String)> = vols
                    .filter_map(|e| e.ok())
                    .filter(|e| e.file_type().map(|ft| ft.is_dir()).unwrap_or(false))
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

        Ok(json!({
            "ok": true,
            "path": target.to_string_lossy(),
            "parent": parent,
            "directories": dirs,
            "shortcuts": shortcuts,
        }))
    })
    .await;

    match res {
        Ok(Ok(val)) => Json(val).into_response(),
        Ok(Err(msg)) => api_error(StatusCode::BAD_REQUEST, msg),
        Err(err) => api_error(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    }
}

async fn set_workspace_root(
    State(ctx): State<RouterCtx>,
    Json(req): Json<SetWorkspaceRootRequest>,
) -> Response {
    // When `session_id` is supplied, update ONLY that session's workspace root (isolated per session!)
    if let Some(sid) = req.session_id.as_deref().filter(|s| !s.trim().is_empty()) {
        return match ctx.daemon.engine.update_session_overrides(
            sid,
            SessionOverrides {
                workspace_root: Some(req.path),
                ..Default::default()
            },
        ) {
            Ok(_) => Json(build_state_response_for(&ctx, Some(sid))).into_response(),
            Err(err) => api_error(StatusCode::BAD_REQUEST, err),
        };
    }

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
    let cfg_lock = ctx.daemon.engine.config_lock();
    let _guard = cfg_lock.lock().expect("config save mutex");
    ctx.daemon.engine.set_workspace_root(clean);
    let cfg = ctx.daemon.engine.config_snapshot();
    if let Err(err) = cfg.save_atomic(&ctx.daemon.config_path) {
        return api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Failed to save config: {err}"),
        );
    }
    Json(build_state_response_for(&ctx, None)).into_response()
}

async fn list_or_search_memory(
    State(ctx): State<RouterCtx>,
    Query(q): Query<MemoryQuery>,
) -> Response {
    let eff_cfg = match q.session_id.as_deref().filter(|s| !s.trim().is_empty()) {
        Some(sid) => ctx.daemon.engine.effective_session_config(sid),
        None => ctx.daemon.engine.config_snapshot(),
    };
    let roots = eff_cfg.resolved_workspace_roots();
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
        Ok(true) => Json(json!({ "ok": true })).into_response(),
        Ok(false) => api_error(StatusCode::NOT_FOUND, format!("Memory '{id}' not found")),
        Err(err) => api_error(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    }
}

async fn clear_memory(
    State(ctx): State<RouterCtx>,
    body: Option<Json<ClearMemoryRequest>>,
) -> Response {
    let req = body.map(|b| b.0).unwrap_or_default();
    let eff_cfg = match req.session_id.as_deref().filter(|s| !s.trim().is_empty()) {
        Some(sid) => ctx.daemon.engine.effective_session_config(sid),
        None => ctx.daemon.engine.config_snapshot(),
    };
    let roots = eff_cfg.resolved_workspace_roots();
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
