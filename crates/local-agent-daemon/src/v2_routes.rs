use crate::presence::PresenceRegistry;
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Multipart, Path as AxumPath, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post};
use axum::{Json, Router};
use chrono::Utc;
use local_agent_core::agents::engine::AgentEngine;
use local_agent_core::artifacts::format_artifact_review_prompt;
use local_agent_core::scheduler::NewScheduleRequest;
use local_agent_core::types::{
    AgentEvent, AssistantMode, AttachmentRef, ProviderKind, ScheduleRecord, ScheduleTriggerKind,
    SessionOverrides,
};
use local_agent_core::vision::{classify_attachment_kind, mime_from_extension};
use local_agent_core::voice::{check_voice_status, synthesize_speech, transcribe_audio};
use serde::Deserialize;
use serde_json::json;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

#[derive(Clone)]
pub struct V2State {
    pub engine: Arc<AgentEngine>,
    pub presence: Arc<PresenceRegistry>,
    pub shutdown: CancellationToken,
}

fn err_json(status: StatusCode, msg: impl Into<String>) -> Response {
    (status, Json(json!({ "ok": false, "error": msg.into() }))).into_response()
}

fn sanitize_upload_filename(raw: &str) -> String {
    let base = std::path::Path::new(raw)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("upload.bin");
    let clean: String = base
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ' ') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = clean.trim().trim_matches('.');
    if trimmed.is_empty() {
        "upload.bin".to_string()
    } else {
        trimmed.chars().take(120).collect()
    }
}

fn find_upload_by_id(uploads_dir: &std::path::Path, upload_id: &str) -> Option<PathBuf> {
    let clean_id: String = upload_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .collect();
    if clean_id.is_empty() {
        return None;
    }
    let prefix = format!("{clean_id}__");
    let entries = std::fs::read_dir(uploads_dir).ok()?;
    for ent in entries.flatten() {
        let name = ent.file_name().to_string_lossy().to_string();
        if name.starts_with(&prefix) && ent.path().is_file() {
            return Some(ent.path());
        }
    }
    None
}

fn attachment_from_stored_path(path: &std::path::Path) -> Option<AttachmentRef> {
    if !path.is_file() {
        return None;
    }
    let full_name = path.file_name()?.to_string_lossy().to_string();
    let (id, display_name) = match full_name.split_once("__") {
        Some((i, rest)) if !i.is_empty() && !rest.is_empty() => (i.to_string(), rest.to_string()),
        _ => (full_name.clone(), full_name.clone()),
    };
    let size_bytes = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    let mime_type = mime_from_extension(path).to_string();
    let kind = classify_attachment_kind(path, Some(&mime_type));
    Some(AttachmentRef {
        id,
        filename: display_name,
        mime_type,
        kind,
        path: path.to_string_lossy().into_owned(),
        size_bytes,
    })
}

pub fn build_v2_routes(state: V2State) -> Router {
    let streaming_upload = Router::new()
        .route("/sessions/{id}/uploads", post(upload_session_files))
        .layer(DefaultBodyLimit::disable());

    let voice_upload = Router::new()
        .route("/voice/transcribe", post(voice_transcribe))
        .layer(DefaultBodyLimit::max(64 * 1024 * 1024));

    Router::new()
        .merge(streaming_upload)
        .merge(voice_upload)
        .route("/sessions/{id}/uploads", get(list_session_uploads))
        .route(
            "/sessions/{id}/uploads/{upload_id}",
            get(get_session_upload).delete(delete_session_upload),
        )
        .route(
            "/sessions/{id}/uploads/{upload_id}/copy-to-workspace",
            post(copy_upload_to_workspace),
        )
        .route(
            "/sessions/{id}/artifacts",
            get(list_artifacts).post(create_artifact),
        )
        .route(
            "/sessions/{id}/artifacts/{aid}",
            get(get_artifact).patch(update_artifact).delete(delete_artifact),
        )
        .route(
            "/sessions/{id}/artifacts/{aid}/review",
            post(review_artifact),
        )
        .route("/schedules", get(list_schedules).post(create_schedule))
        .route(
            "/schedules/{id}",
            patch(patch_schedule).delete(delete_schedule),
        )
        .route("/schedules/{id}/runs", get(list_schedule_runs))
        .route("/schedules/{id}/run-now", post(run_schedule_now))
        .route("/voice/status", get(voice_status))
        .route("/voice/speak", post(voice_speak))
        .with_state(state)
}

// ── Streaming Unlimited Per-Session File & Image Uploads ──

async fn upload_session_files(
    State(st): State<V2State>,
    AxumPath(session_id): AxumPath<String>,
    mut multipart: Multipart,
) -> Response {
    let uploads_dir = st.engine.uploads_dir_for_session(&session_id);
    if let Err(err) = tokio::fs::create_dir_all(&uploads_dir).await {
        return err_json(StatusCode::INTERNAL_SERVER_ERROR, err.to_string());
    }

    let mut uploaded: Vec<AttachmentRef> = Vec::new();
    loop {
        let next_field = match multipart.next_field().await {
            Ok(Some(f)) => f,
            Ok(None) => break,
            Err(err) => {
                return err_json(
                    StatusCode::BAD_REQUEST,
                    format!("Malformed multipart upload: {err}"),
                );
            }
        };
        let raw_name = next_field
            .file_name()
            .unwrap_or("upload.bin")
            .to_string();
        let content_type = next_field.content_type().map(String::from);
        let safe_name = sanitize_upload_filename(&raw_name);
        let id = format!("upl_{}", &Uuid::new_v4().simple().to_string()[..10]);
        let stored_path = uploads_dir.join(format!("{id}__{safe_name}"));

        let mut file = match tokio::fs::File::create(&stored_path).await {
            Ok(f) => f,
            Err(err) => return err_json(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
        };

        let mut total_bytes: u64 = 0;
        let mut field = next_field;
        while let Ok(Some(chunk)) = field.chunk().await {
            if let Err(err) = file.write_all(&chunk).await {
                let _ = tokio::fs::remove_file(&stored_path).await;
                return err_json(StatusCode::INTERNAL_SERVER_ERROR, err.to_string());
            }
            total_bytes += chunk.len() as u64;
        }
        if let Err(err) = file.flush().await {
            let _ = tokio::fs::remove_file(&stored_path).await;
            return err_json(StatusCode::INTERNAL_SERVER_ERROR, err.to_string());
        }

        let mime_type = content_type
            .filter(|m| !m.is_empty() && m != "application/octet-stream")
            .unwrap_or_else(|| mime_from_extension(&stored_path).to_string());
        let kind = classify_attachment_kind(&stored_path, Some(&mime_type));
        uploaded.push(AttachmentRef {
            id,
            filename: safe_name,
            mime_type,
            kind,
            path: stored_path.to_string_lossy().into_owned(),
            size_bytes: total_bytes,
        });
    }

    if uploaded.is_empty() {
        return err_json(StatusCode::BAD_REQUEST, "No files found in multipart upload.");
    }

    Json(json!({
        "ok": true,
        "count": uploaded.len(),
        "attachments": uploaded,
    }))
    .into_response()
}

async fn list_session_uploads(
    State(st): State<V2State>,
    AxumPath(session_id): AxumPath<String>,
) -> Response {
    let dir = st.engine.uploads_dir_for_session(&session_id);
    let mut items = Vec::new();
    if let Ok(entries) = std::fs::read_dir(&dir) {
        for ent in entries.flatten() {
            if let Some(att) = attachment_from_stored_path(&ent.path()) {
                items.push(att);
            }
        }
    }
    Json(json!({ "ok": true, "attachments": items })).into_response()
}

async fn get_session_upload(
    State(st): State<V2State>,
    AxumPath((session_id, upload_id)): AxumPath<(String, String)>,
) -> Response {
    let dir = st.engine.uploads_dir_for_session(&session_id);
    let Some(path) = find_upload_by_id(&dir, &upload_id) else {
        return err_json(StatusCode::NOT_FOUND, "Uploaded file not found");
    };
    match tokio::fs::read(&path).await {
        Ok(bytes) => {
            let mime = mime_from_extension(&path);
            let mut resp = Response::new(axum::body::Body::from(bytes));
            resp.headers_mut().insert(
                header::CONTENT_TYPE,
                HeaderValue::from_str(mime)
                    .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream")),
            );
            resp.headers_mut().insert(
                header::CACHE_CONTROL,
                HeaderValue::from_static("private, max-age=3600"),
            );
            resp
        }
        Err(err) => err_json(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    }
}

async fn delete_session_upload(
    State(st): State<V2State>,
    AxumPath((session_id, upload_id)): AxumPath<(String, String)>,
) -> Response {
    let dir = st.engine.uploads_dir_for_session(&session_id);
    let Some(path) = find_upload_by_id(&dir, &upload_id) else {
        return err_json(StatusCode::NOT_FOUND, "Uploaded file not found");
    };
    match tokio::fs::remove_file(&path).await {
        Ok(()) => Json(json!({ "ok": true, "deleted": upload_id })).into_response(),
        Err(err) => err_json(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    }
}

async fn copy_upload_to_workspace(
    State(st): State<V2State>,
    AxumPath((session_id, upload_id)): AxumPath<(String, String)>,
) -> Response {
    let dir = st.engine.uploads_dir_for_session(&session_id);
    let Some(src) = find_upload_by_id(&dir, &upload_id) else {
        return err_json(StatusCode::NOT_FOUND, "Uploaded file not found");
    };
    let Some(att) = attachment_from_stored_path(&src) else {
        return err_json(StatusCode::NOT_FOUND, "Uploaded file metadata unavailable");
    };
    let eff = st.engine.effective_session_config(&session_id);
    let Some(ws_root) = eff.resolved_workspace_roots().into_iter().next() else {
        return err_json(StatusCode::BAD_REQUEST, "No active workspace root configured");
    };
    let mut dst = ws_root.join(&att.filename);
    if dst.exists() {
        let stem = dst
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("file")
            .to_string();
        let ext = dst
            .extension()
            .and_then(|s| s.to_str())
            .map(|e| format!(".{e}"))
            .unwrap_or_default();
        dst = ws_root.join(format!("{stem}_{}{ext}", Utc::now().format("%H%M%S")));
    }
    match tokio::fs::copy(&src, &dst).await {
        Ok(bytes) => Json(json!({
            "ok": true,
            "destination": dst.to_string_lossy(),
            "bytes": bytes,
        }))
        .into_response(),
        Err(err) => err_json(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    }
}

// ── Commentable Markdown Artifacts ──

#[derive(Debug, Deserialize)]
struct CreateArtifactBody {
    title: String,
    #[serde(default)]
    kind: String,
    content: String,
}

#[derive(Debug, Deserialize, Default)]
#[serde(default)]
struct UpdateArtifactBody {
    title: Option<String>,
    content: Option<String>,
    status: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ReviewCommentInput {
    #[serde(default)]
    quote: String,
    comment: String,
}

#[derive(Debug, Deserialize, Default)]
#[serde(default)]
struct ReviewArtifactBody {
    comments: Vec<ReviewCommentInput>,
    approved: bool,
    general_note: Option<String>,
}

async fn list_artifacts(
    State(st): State<V2State>,
    AxumPath(session_id): AxumPath<String>,
) -> Response {
    match st.engine.artifact_store().list_for_session(&session_id) {
        Ok(items) => Json(json!({ "ok": true, "artifacts": items })).into_response(),
        Err(err) => err_json(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    }
}

async fn create_artifact(
    State(st): State<V2State>,
    AxumPath(session_id): AxumPath<String>,
    Json(body): Json<CreateArtifactBody>,
) -> Response {
    match st
        .engine
        .artifact_store()
        .create(&session_id, &body.title, &body.kind, &body.content)
    {
        Ok(art) => Json(json!({ "ok": true, "artifact": art })).into_response(),
        Err(err) => err_json(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    }
}

async fn get_artifact(
    State(st): State<V2State>,
    AxumPath((_session_id, aid)): AxumPath<(String, String)>,
) -> Response {
    match st.engine.artifact_store().get(&aid) {
        Ok(Some(art)) => Json(json!({ "ok": true, "artifact": art })).into_response(),
        Ok(None) => err_json(StatusCode::NOT_FOUND, "Artifact not found"),
        Err(err) => err_json(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    }
}

async fn update_artifact(
    State(st): State<V2State>,
    AxumPath((_session_id, aid)): AxumPath<(String, String)>,
    Json(body): Json<UpdateArtifactBody>,
) -> Response {
    match st.engine.artifact_store().update(
        &aid,
        body.title.as_deref(),
        body.content.as_deref(),
        body.status.as_deref(),
    ) {
        Ok(Some(art)) => Json(json!({ "ok": true, "artifact": art })).into_response(),
        Ok(None) => err_json(StatusCode::NOT_FOUND, "Artifact not found"),
        Err(err) => err_json(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    }
}

async fn delete_artifact(
    State(st): State<V2State>,
    AxumPath((_session_id, aid)): AxumPath<(String, String)>,
) -> Response {
    match st.engine.artifact_store().delete(&aid) {
        Ok(true) => Json(json!({ "ok": true })).into_response(),
        Ok(false) => err_json(StatusCode::NOT_FOUND, "Artifact not found"),
        Err(err) => err_json(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    }
}

async fn review_artifact(
    State(st): State<V2State>,
    AxumPath((_session_id, aid)): AxumPath<(String, String)>,
    Json(body): Json<ReviewArtifactBody>,
) -> Response {
    let pairs: Vec<(String, String)> = body
        .comments
        .into_iter()
        .map(|c| (c.quote, c.comment))
        .collect();
    let new_status = if body.approved && pairs.is_empty() {
        Some("approved")
    } else if !pairs.is_empty() {
        Some("changes_requested")
    } else {
        None
    };
    match st
        .engine
        .artifact_store()
        .add_comments(&aid, &pairs, new_status)
    {
        Ok(Some(art)) => {
            let prompt = format_artifact_review_prompt(
                &art,
                &pairs,
                body.approved,
                body.general_note.as_deref(),
            );
            Json(json!({
                "ok": true,
                "artifact": art,
                "review_prompt": prompt,
            }))
            .into_response()
        }
        Ok(None) => err_json(StatusCode::NOT_FOUND, "Artifact not found"),
        Err(err) => err_json(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    }
}

// ── 24/7 GPU-Polite Scheduled Automations ──

#[derive(Debug, Deserialize)]
struct CreateScheduleBody {
    #[serde(default)]
    name: String,
    prompt: String,
    #[serde(default)]
    trigger_kind: ScheduleTriggerKind,
    #[serde(default)]
    cron_expr: String,
    #[serde(default)]
    run_at_utc: Option<String>,
    #[serde(default)]
    workspace_root: Option<String>,
    #[serde(default)]
    provider: Option<ProviderKind>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    assistant_mode: Option<AssistantMode>,
    #[serde(default)]
    web_enabled: Option<bool>,
    #[serde(default)]
    allow_writes: Option<bool>,
    #[serde(default)]
    reuse_session: Option<bool>,
}

#[derive(Debug, Deserialize, Default)]
#[serde(default)]
struct PatchScheduleBody {
    enabled: Option<bool>,
    allow_writes: Option<bool>,
}

async fn list_schedules(State(st): State<V2State>) -> Response {
    match st.engine.schedule_store().list() {
        Ok(items) => Json(json!({ "ok": true, "schedules": items })).into_response(),
        Err(err) => err_json(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    }
}

async fn create_schedule(
    State(st): State<V2State>,
    Json(body): Json<CreateScheduleBody>,
) -> Response {
    let cfg = st.engine.config_snapshot();
    let ws_root = body
        .workspace_root
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| {
            cfg.resolved_workspace_roots()
                .first()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_else(|| ".".to_string())
        });
    let prov = body.provider.unwrap_or(cfg.active_provider);
    let model = body
        .model
        .filter(|s| !s.trim().is_empty())
        .or_else(|| Some(cfg.provider_settings(prov).model.clone()));

    let req = NewScheduleRequest {
        name: body.name,
        prompt: body.prompt,
        trigger_kind: body.trigger_kind,
        cron_expr: body.cron_expr,
        run_at_utc: body.run_at_utc,
        enabled: true,
        workspace_root: ws_root,
        provider: Some(prov),
        model,
        assistant_mode: body.assistant_mode.unwrap_or(AssistantMode::Light),
        web_enabled: body.web_enabled.unwrap_or(true),
        allow_writes: body.allow_writes.unwrap_or(false),
        reuse_session: body.reuse_session.unwrap_or(false),
    };
    match st.engine.schedule_store().create(req) {
        Ok(sched) => Json(json!({ "ok": true, "schedule": sched })).into_response(),
        Err(err) => err_json(StatusCode::BAD_REQUEST, err),
    }
}

async fn patch_schedule(
    State(st): State<V2State>,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<PatchScheduleBody>,
) -> Response {
    if let Some(en) = body.enabled {
        match st.engine.schedule_store().set_enabled(&id, en) {
            Ok(Some(_)) => {}
            Ok(None) => return err_json(StatusCode::NOT_FOUND, "Schedule not found"),
            Err(err) => return err_json(StatusCode::BAD_REQUEST, err),
        }
    }
    if let Some(aw) = body.allow_writes {
        match st.engine.schedule_store().set_allow_writes(&id, aw) {
            Ok(Some(_)) => {}
            Ok(None) => return err_json(StatusCode::NOT_FOUND, "Schedule not found"),
            Err(err) => return err_json(StatusCode::BAD_REQUEST, err),
        }
    }
    match st.engine.schedule_store().get(&id) {
        Ok(Some(s)) => Json(json!({ "ok": true, "schedule": s })).into_response(),
        Ok(None) => err_json(StatusCode::NOT_FOUND, "Schedule not found"),
        Err(err) => err_json(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    }
}

async fn delete_schedule(
    State(st): State<V2State>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    match st.engine.schedule_store().delete(&id) {
        Ok(true) => Json(json!({ "ok": true, "deleted": id })).into_response(),
        Ok(false) => err_json(StatusCode::NOT_FOUND, "Schedule not found"),
        Err(err) => err_json(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    }
}

async fn list_schedule_runs(
    State(st): State<V2State>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    match st.engine.schedule_store().list_runs(&id, 25) {
        Ok(runs) => Json(json!({ "ok": true, "runs": runs })).into_response(),
        Err(err) => err_json(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    }
}

async fn run_schedule_now(
    State(st): State<V2State>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let sched = match st.engine.schedule_store().get(&id) {
        Ok(Some(s)) => s,
        Ok(None) => return err_json(StatusCode::NOT_FOUND, "Schedule not found"),
        Err(err) => return err_json(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    };
    let st_clone = st.clone();
    tokio::spawn(async move {
        execute_scheduled_job(st_clone, sched).await;
    });
    Json(json!({ "ok": true, "triggered": id })).into_response()
}

pub fn spawn_scheduler_loop(state: V2State) {
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(15));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                _ = state.shutdown.cancelled() => break,
                _ = interval.tick() => {
                    if let Ok(due) = state.engine.schedule_store().list_due(Utc::now()) {
                        for sched in due {
                            let st = state.clone();
                            tokio::spawn(async move {
                                execute_scheduled_job(st, sched).await;
                            });
                        }
                    }
                }
            }
        }
    });
}

async fn execute_scheduled_job(state: V2State, sched: ScheduleRecord) {
    let cfg = state.engine.config_snapshot();
    let provider_kind = sched.provider.unwrap_or(cfg.active_provider);
    let model_name = sched
        .model
        .clone()
        .unwrap_or_else(|| cfg.provider_settings(provider_kind).model.clone());
    let ws_root = if !sched.workspace_root.trim().is_empty() {
        sched.workspace_root.clone()
    } else {
        cfg.resolved_workspace_roots()
            .first()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|| ".".to_string())
    };

    let sid = if sched.reuse_session {
        if let Some(existing) = sched.session_id.clone() {
            state.engine.ensure_session_runtime(&existing);
            existing
        } else {
            let title = format!("[Auto] {}", sched.name);
            match state.engine.session_store().create_session(Some(&title), &ws_root) {
                Ok(s) => {
                    state.engine.ensure_session_runtime(&s.id);
                    s.id
                }
                Err(_) => return,
            }
        }
    } else {
        let ts = chrono::Local::now().format("%b %d %H:%M");
        let title = format!("[Auto] {} · {ts}", sched.name);
        match state.engine.session_store().create_session(Some(&title), &ws_root) {
            Ok(s) => {
                state.engine.ensure_session_runtime(&s.id);
                s.id
            }
            Err(_) => return,
        }
    };

    let Ok(run_id) = state.engine.schedule_store().mark_running(&sched.id, &sid) else {
        return;
    };

    // Configure session overrides for this scheduled run
    let ov = SessionOverrides {
        workspace_root: Some(ws_root),
        provider: Some(provider_kind),
        model: Some(model_name.clone()),
        assistant_mode: Some(sched.assistant_mode),
        web_enabled: Some(sched.web_enabled),
        ..Default::default()
    };
    let _ = state.engine.update_session_overrides(&sid, ov);

    // GPU-polite lock acquisition for local models (never interrupts active human sessions)
    let mut on_finish: Option<Box<dyn FnOnce() + Send>> = None;
    if provider_kind.is_local() {
        let policy = cfg.server.local_lock_policy;
        let mut waited_secs = 0u64;
        loop {
            if state.shutdown.is_cancelled() {
                let _ = state.engine.schedule_store().mark_finished(
                    &sched.id,
                    &run_id,
                    &sid,
                    "cancelled",
                    "Daemon shutting down before local GPU became free.",
                );
                return;
            }
            match state.presence.try_acquire_local_lock(
                &sid,
                &format!("[Auto] {}", sched.name),
                None,
                "Scheduled Automation",
                provider_kind,
                &model_name,
                policy,
            ) {
                Ok(lock_token) => {
                    let pres = state.presence.clone();
                    let eng = state.engine.clone();
                    let sid_c = sid.clone();
                    on_finish = Some(Box::new(move || {
                        let latest = eng.config_snapshot();
                        pres.mark_local_run_finished(
                            &sid_c,
                            &lock_token,
                            latest.server.local_lock_policy,
                            0, // release immediately after automated cron finishes
                        );
                    }));
                    break;
                }
                Err(_) => {
                    if waited_secs >= 900 {
                        let _ = state.engine.schedule_store().mark_finished(
                            &sched.id,
                            &run_id,
                            &sid,
                            "deferred_timeout",
                            "Skipped: local GPU remained busy for 15 minutes.",
                        );
                        return;
                    }
                    tokio::select! {
                        _ = state.shutdown.cancelled() => return,
                        _ = tokio::time::sleep(Duration::from_secs(15)) => {
                            waited_secs += 15;
                        }
                    }
                }
            }
        }
    }

    let (_rid, mut rx) = state.engine.start_run_for_session_with_options(
        &sid,
        sched.prompt.clone(),
        Vec::new(),
        !sched.allow_writes,
        on_finish,
    );

    let mut collected = String::new();
    let mut last_error: Option<String> = None;
    while let Some(ev) = rx.recv().await {
        match ev {
            AgentEvent::Token { content } => collected.push_str(&content),
            AgentEvent::Error { error } => last_error = Some(error),
            AgentEvent::Interrupted { message } => last_error = Some(message),
            AgentEvent::Complete { .. } => break,
            _ => {}
        }
    }

    let (status, summary) = if let Some(err) = last_error {
        ("error", err)
    } else if collected.trim().is_empty() {
        ("ok", "Completed with no text output.".to_string())
    } else {
        ("ok", collected.trim().chars().take(500).collect())
    };
    let _ = state
        .engine
        .schedule_store()
        .mark_finished(&sched.id, &run_id, &sid, status, &summary);
}

// ── Native Local Neural Voice Routes (Whisper STT + Kokoro-82M TTS) ──

#[derive(Debug, Deserialize)]
struct SpeakRequestBody {
    text: String,
    #[serde(default)]
    voice: Option<String>,
    #[serde(default)]
    speed: Option<f32>,
}

async fn voice_status(State(st): State<V2State>) -> Response {
    let cfg = st.engine.config_snapshot();
    let status = check_voice_status(&cfg.voice).await;
    Json(json!({ "ok": true, "voice": status })).into_response()
}

async fn voice_transcribe(
    State(st): State<V2State>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let cfg = st.engine.config_snapshot();
    let mime = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("audio/webm");
    let filename = headers
        .get("x-audio-filename")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("recording.webm");
    match transcribe_audio(&cfg, body.to_vec(), filename, mime).await {
        Ok(text) => Json(json!({ "ok": true, "text": text })).into_response(),
        Err(err) => err_json(StatusCode::BAD_GATEWAY, err),
    }
}

async fn voice_speak(
    State(st): State<V2State>,
    Json(req): Json<SpeakRequestBody>,
) -> Response {
    let cfg = st.engine.config_snapshot();
    match synthesize_speech(&cfg.voice, &req.text, req.voice.as_deref(), req.speed).await {
        Ok((bytes, content_type)) => {
            let mut resp = Response::new(axum::body::Body::from(bytes));
            resp.headers_mut().insert(
                header::CONTENT_TYPE,
                HeaderValue::from_str(&content_type)
                    .unwrap_or_else(|_| HeaderValue::from_static("audio/wav")),
            );
            resp
        }
        Err(err) => err_json(StatusCode::BAD_GATEWAY, err),
    }
}
