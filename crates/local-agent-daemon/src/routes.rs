use crate::auth::require_bearer_auth;
use async_stream::stream;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{header, HeaderValue, StatusCode};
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
use local_agent_core::tools::guard::GuardError;
use local_agent_core::types::{
    AgentEvent, ClassifierMode, ConnectionTestResult, ContextMode, HitlResponse, MemoryItem,
    ProviderKind, SafetyMode, ScratchpadSnapshot,
};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::convert::Infallible;
use std::path::PathBuf;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

#[derive(Clone)]
pub struct DaemonState {
    pub engine: Arc<AgentEngine>,
    pub config_path: Arc<PathBuf>,
    pub token: Arc<String>,
    pub shutdown: CancellationToken,
}

#[derive(Debug, Serialize)]
pub struct DaemonStateResponse {
    pub config: AppConfig,
    pub config_path: String,
    pub active_session_id: String,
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

pub fn build_router(state: DaemonState) -> Router {
    let token = state.token.clone();
    let v1 = Router::new()
        .route("/health", get(health))
        .route("/state", get(get_state))
        .route("/config", patch(patch_config))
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
        .route("/workspace/root", post(set_workspace_root))
        .route("/memory", get(list_or_search_memory))
        .route("/memory/{id}", delete(delete_memory))
        .route("/memory/clear", post(clear_memory))
        .layer(middleware::from_fn_with_state(token, require_bearer_auth));

    Router::new().nest("/v1", v1).with_state(state)
}

fn build_state_response(state: &DaemonState) -> DaemonStateResponse {
    let cfg = state.engine.config_snapshot();
    let roots = cfg.resolved_workspace_roots();
    let workspace_root = roots
        .first()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|| ".".to_string());
    let profile = cfg.active_context_profile();
    let active_model = cfg.provider_settings(cfg.active_provider).model.clone();

    let mut saved_models = BTreeMap::new();
    for kind in ProviderKind::ALL {
        saved_models.insert(kind, cfg.saved_models(kind, &[]));
    }

    DaemonStateResponse {
        active_session_id: state.engine.active_session_id(),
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

fn api_error(status: StatusCode, msg: impl Into<String>) -> Response {
    (status, Json(json!({ "ok": false, "error": msg.into() }))).into_response()
}

fn guard_err_response(err: GuardError) -> Response {
    api_error(StatusCode::FORBIDDEN, err.to_string())
}

async fn health() -> Json<Value> {
    Json(json!({
        "ok": true,
        "version": env!("CARGO_PKG_VERSION"),
    }))
}

async fn get_state(State(state): State<DaemonState>) -> Json<DaemonStateResponse> {
    Json(build_state_response(&state))
}

async fn patch_config(
    State(state): State<DaemonState>,
    Json(patch): Json<ConfigPatch>,
) -> Response {
    let mut cfg = if let Some(full) = patch.full_config {
        full
    } else {
        state.engine.config_snapshot()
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
        let expanded = expand_tilde(std::path::Path::new(ws.trim()));
        if !expanded.is_dir() {
            return api_error(
                StatusCode::BAD_REQUEST,
                format!("Workspace directory does not exist: {}", expanded.display()),
            );
        }
        cfg.workspace.roots = vec![expanded];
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
            if let Some(ctx) = ppatch.context_window {
                cfg.provider_settings_mut(kind).context_window = ctx;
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
    state.engine.update_config(cfg.clone());
    if let Err(err) = cfg.save_atomic(&state.config_path) {
        return api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Failed to save config: {err}"),
        );
    }

    Json(build_state_response(&state)).into_response()
}

async fn test_provider(
    State(state): State<DaemonState>,
    Json(req): Json<TestProviderRequest>,
) -> Json<ConnectionTestResult> {
    let mut cfg = state.engine.config_snapshot();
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
    State(state): State<DaemonState>,
    Json(req): Json<StartRunRequest>,
) -> Response {
    if req.prompt.trim().is_empty() {
        return api_error(StatusCode::BAD_REQUEST, "Prompt cannot be empty");
    }

    let (_run_id, mut rx) = state.engine.start_run(req.prompt, req.session_id);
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
    resp
}

async fn respond_hitl(
    State(state): State<DaemonState>,
    AxumPath(action_id): AxumPath<String>,
    Json(body): Json<HitlResponse>,
) -> Response {
    if state.engine.submit_hitl_response(&action_id, body) {
        Json(json!({ "ok": true })).into_response()
    } else {
        api_error(
            StatusCode::NOT_FOUND,
            format!("No pending HITL action for id '{action_id}'"),
        )
    }
}

async fn interrupt_run(State(state): State<DaemonState>) -> Json<Value> {
    state.engine.interrupt();
    Json(json!({ "ok": true }))
}

async fn redirect_run(
    State(state): State<DaemonState>,
    Json(req): Json<RedirectRequest>,
) -> Response {
    if req.feedback.trim().is_empty() {
        return api_error(StatusCode::BAD_REQUEST, "Redirect feedback cannot be empty");
    }
    state.engine.redirect(&req.feedback);
    Json(json!({ "ok": true })).into_response()
}

async fn reset_session(State(state): State<DaemonState>) -> Json<Value> {
    let session_id = state.engine.reset_session();
    Json(json!({ "ok": true, "session_id": session_id }))
}

async fn list_sessions(
    State(state): State<DaemonState>,
    Query(q): Query<SessionsQuery>,
) -> Json<Value> {
    let limit = q.limit.unwrap_or(50).clamp(1, 200);
    let sessions = state.engine.list_sessions(limit);
    let active_session_id = state.engine.active_session_id();
    Json(json!({
        "sessions": sessions,
        "active_session_id": active_session_id,
    }))
}

async fn create_session(
    State(state): State<DaemonState>,
    body: Option<Json<CreateSessionRequest>>,
) -> Response {
    let req = body.map(|b| b.0).unwrap_or_default();
    let ws = req.workspace_root.unwrap_or_else(|| {
        state
            .engine
            .config_snapshot()
            .resolved_workspace_roots()
            .first()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|| ".".to_string())
    });

    match state
        .engine
        .session_store()
        .create_session(req.title.as_deref(), &ws)
    {
        Ok(summary) => {
            let _ = state.engine.load_session(&summary.id);
            Json(summary).into_response()
        }
        Err(err) => api_error(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    }
}

async fn get_session(
    State(state): State<DaemonState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    match state.engine.session_store().get_session(&id) {
        Ok(Some(rec)) => Json::<SessionRecord>(rec).into_response(),
        Ok(None) => api_error(StatusCode::NOT_FOUND, format!("Session '{id}' not found")),
        Err(err) => api_error(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    }
}

async fn activate_session(
    State(state): State<DaemonState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    match state.engine.load_session(&id) {
        Some(rec) => Json(rec).into_response(),
        None => api_error(StatusCode::NOT_FOUND, format!("Session '{id}' not found")),
    }
}

async fn rename_session(
    State(state): State<DaemonState>,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<RenameSessionRequest>,
) -> Response {
    if req.title.trim().is_empty() {
        return api_error(StatusCode::BAD_REQUEST, "Title cannot be empty");
    }
    match state.engine.session_store().rename_session(&id, &req.title) {
        Ok(true) => Json(json!({ "ok": true })).into_response(),
        Ok(false) => api_error(StatusCode::NOT_FOUND, format!("Session '{id}' not found")),
        Err(err) => api_error(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    }
}

async fn delete_session(
    State(state): State<DaemonState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let was_active = state.engine.active_session_id() == id;
    match state.engine.session_store().delete_session(&id) {
        Ok(deleted) => {
            if !deleted {
                return api_error(StatusCode::NOT_FOUND, format!("Session '{id}' not found"));
            }
            let active_session_id = if was_active {
                state.engine.reset_session()
            } else {
                state.engine.active_session_id()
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
    State(state): State<DaemonState>,
    Query(q): Query<TreeQuery>,
) -> Response {
    let cfg = state.engine.config_snapshot();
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
    State(state): State<DaemonState>,
    Query(q): Query<PreviewQuery>,
) -> Response {
    let cfg = state.engine.config_snapshot();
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

async fn set_workspace_root(
    State(state): State<DaemonState>,
    Json(req): Json<SetWorkspaceRootRequest>,
) -> Response {
    let expanded = expand_tilde(std::path::Path::new(req.path.trim()));
    if !expanded.is_dir() {
        return api_error(
            StatusCode::BAD_REQUEST,
            format!("Workspace directory does not exist: {}", expanded.display()),
        );
    }
    state.engine.set_workspace_root(expanded);
    let cfg = state.engine.config_snapshot();
    if let Err(err) = cfg.save_atomic(&state.config_path) {
        return api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Failed to save config: {err}"),
        );
    }
    Json(build_state_response(&state)).into_response()
}

async fn list_or_search_memory(
    State(state): State<DaemonState>,
    Query(q): Query<MemoryQuery>,
) -> Response {
    let cfg = state.engine.config_snapshot();
    let roots = cfg.resolved_workspace_roots();
    let proj_root = roots.first().map(|p| p.to_string_lossy().into_owned());
    let scope_filter = if q.scope.as_deref() == Some("all") {
        None
    } else {
        proj_root.as_deref()
    };
    let limit = q.limit.unwrap_or(50).clamp(1, 500);

    let items_res: Result<Vec<MemoryItem>, _> = match q.q.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(query) => state
            .engine
            .memory_store()
            .query_memories(query, scope_filter, limit, 0.05)
            .await,
        None => state.engine.memory_store().list_memories(scope_filter, limit),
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
    State(state): State<DaemonState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    match state.engine.memory_store().delete_memory(&id) {
        Ok(deleted) => Json(json!({ "ok": deleted })).into_response(),
        Err(err) => api_error(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    }
}

async fn clear_memory(
    State(state): State<DaemonState>,
    body: Option<Json<ClearMemoryRequest>>,
) -> Response {
    let req = body.map(|b| b.0).unwrap_or_default();
    let cfg = state.engine.config_snapshot();
    let roots = cfg.resolved_workspace_roots();
    let proj_root = roots.first().map(|p| p.to_string_lossy().into_owned());
    let scope_filter = if req.scope.as_deref() == Some("all") {
        None
    } else {
        proj_root.as_deref()
    };

    match state.engine.memory_store().clear_memories(scope_filter) {
        Ok(deleted) => Json(json!({ "ok": true, "deleted": deleted })).into_response(),
        Err(err) => api_error(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    }
}
