use async_stream::stream;
use async_trait::async_trait;
use futures_util::StreamExt;
use local_agent_core::agents::engine::AgentEngine;
use local_agent_core::config::AppConfig;
use local_agent_core::providers::{ChatRequest, LlmProvider, ProviderStream};
use local_agent_core::types::{
    AgentEvent, ClassifierMode, ConnectionTestResult, ContextMode, HitlResponse, ProviderChunk,
    ProviderKind, Role, SafetyMode, ToolCall,
};
use local_agent_daemon::auth::generate_token;
use local_agent_daemon::{build_router, DaemonState};
use reqwest::Client;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::Arc;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

struct ScriptedDaemonProvider;

#[async_trait]
impl LlmProvider for ScriptedDaemonProvider {
    fn id(&self) -> ProviderKind {
        ProviderKind::Magnitude
    }
    fn label(&self) -> &'static str {
        "MockDaemon"
    }
    fn model(&self) -> &str {
        "mock-daemon-model"
    }
    fn context_window(&self) -> usize {
        65_536
    }
    fn endpoint_url(&self) -> Option<&str> {
        None
    }
    async fn test_connection(&self, _cancel: CancellationToken) -> ConnectionTestResult {
        ConnectionTestResult {
            ok: true,
            message: "ok".into(),
            models: vec!["mock-daemon-model".into()],
            normalized_url: None,
        }
    }

    fn chat_stream(&self, req: ChatRequest, cancel: CancellationToken) -> ProviderStream<'_> {
        let last_msg = req.messages.last().cloned();
        let last_is_tool = last_msg.as_ref().is_some_and(|m| m.role == Role::Tool);
        let prompt_txt = last_msg.map(|m| m.content).unwrap_or_default();

        if prompt_txt.contains("SLOW_INTERRUPT_TEST") && !last_is_tool {
            return Box::pin(stream! {
                yield ProviderChunk::Token { content: "Starting slow work — ".into() };
                cancel.cancelled().await;
            });
        }

        if !last_is_tool {
            let tc = ToolCall::function(
                "call_write_1",
                "write_file",
                json!({
                    "path": "notes/hello.txt",
                    "content": "UTF-8 clean — ’ “” 🚀\n"
                })
                .to_string(),
            );
            return Box::pin(stream! {
                yield ProviderChunk::ToolCall { tool_call: tc.clone() };
                yield ProviderChunk::Done {
                    content: String::new(),
                    thinking: String::new(),
                    tool_calls: vec![tc],
                    finish_reason: Some("tool_calls".into()),
                    ttft_ms: Some(12),
                    tok_per_sec: Some(80.0),
                    output_tokens_est: 18,
                };
            });
        }

        let reply = "Created `notes/hello.txt` — clean UTF-8 ’ “” 🚀!".to_string();
        Box::pin(stream! {
            yield ProviderChunk::Token { content: reply.clone() };
            yield ProviderChunk::Done {
                content: reply,
                thinking: String::new(),
                tool_calls: vec![],
                finish_reason: Some("stop".into()),
                ttft_ms: Some(10),
                tok_per_sec: Some(90.0),
                output_tokens_est: 16,
            };
        })
    }
}

struct TestServer {
    base_url: String,
    token: String,
    workspace: PathBuf,
    _tempdir: tempfile::TempDir,
}

async fn spawn_test_daemon() -> TestServer {
    let td = tempfile::tempdir().unwrap();
    let ws = td.path().join("workspace");
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::write(ws.join("readme.md"), "# Hello Workspace\nLine 2\n").unwrap();

    let mut cfg = AppConfig {
        active_provider: ProviderKind::Magnitude,
        safety_mode: SafetyMode::Safe,
        context_mode: ContextMode::Normal,
        ..Default::default()
    };
    cfg.agents.classifier_mode = ClassifierMode::DirectOnly;
    cfg.agents.critic_enabled = false;
    cfg.workspace.roots = vec![ws.clone()];
    cfg.workspace.output_dir = td.path().join("output");
    cfg.workspace.data_dir = td.path().join("data");
    cfg.workspace.log_dir = td.path().join("logs");

    let config_path = td.path().join("config.toml");
    cfg.save_atomic(&config_path).unwrap();

    let engine = Arc::new(
        AgentEngine::new(
            cfg,
            Some(td.path().join("data/memory.db")),
            Some(td.path().join("data/sessions.db")),
            true,
        )
        .unwrap(),
    );
    engine.set_provider_override(Some(Arc::new(ScriptedDaemonProvider)));

    let token = generate_token();
    let state = DaemonState {
        engine,
        config_path: Arc::new(config_path),
        token: Arc::new(token.clone()),
        shutdown: CancellationToken::new(),
    };

    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let router = build_router(state);

    tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });

    TestServer {
        base_url: format!("http://127.0.0.1:{port}"),
        token,
        workspace: ws,
        _tempdir: td,
    }
}

#[tokio::test]
async fn daemon_enforces_bearer_auth_and_returns_all_five_providers() {
    let srv = spawn_test_daemon().await;
    let client = Client::new();

    // Missing token -> 401
    let r1 = client
        .get(format!("{}/v1/state", srv.base_url))
        .send()
        .await
        .unwrap();
    assert_eq!(r1.status(), 401);

    // Wrong token -> 401
    let r2 = client
        .get(format!("{}/v1/state", srv.base_url))
        .bearer_auth("wrong-token")
        .send()
        .await
        .unwrap();
    assert_eq!(r2.status(), 401);

    // Valid token -> 200 with all 5 providers
    let r3 = client
        .get(format!("{}/v1/state", srv.base_url))
        .bearer_auth(&srv.token)
        .send()
        .await
        .unwrap();
    assert_eq!(r3.status(), 200);
    let body: Value = r3.json().await.unwrap();
    let saved = body["saved_models"].as_object().unwrap();
    for key in ["magnitude", "openrouter", "openai_compatible", "ollama", "gemini"] {
        assert!(saved.contains_key(key), "missing provider key {key}");
    }
}

#[tokio::test]
async fn daemon_streams_utf8_sse_diff_hitl_approval_and_writes_file() {
    let srv = spawn_test_daemon().await;
    let client = Client::new();

    let resp = client
        .post(format!("{}/v1/runs", srv.base_url))
        .bearer_auth(&srv.token)
        .json(&json!({ "prompt": "Write notes/hello.txt cleanly" }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    let ct = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    assert!(
        ct.contains("text/event-stream") && ct.contains("utf-8"),
        "Expected UTF-8 SSE header, got: {ct}"
    );

    let mut stream = resp.bytes_stream();
    let mut buf = String::new();
    let mut saw_diff = false;
    let mut saw_complete = false;
    let mut tokens = String::new();

    while let Some(chunk) = stream.next().await {
        let bytes = chunk.unwrap();
        let text = std::str::from_utf8(&bytes).expect("SSE chunk must be valid UTF-8");
        buf.push_str(text);

        while let Some(pos) = buf.find("\n\n") {
            let frame = buf[..pos].to_string();
            buf.drain(..pos + 2);
            for line in frame.lines() {
                if let Some(data_raw) = line.strip_prefix("data:") {
                    let ev: AgentEvent = serde_json::from_str(data_raw.trim()).unwrap();
                    match &ev {
                        AgentEvent::ToolApprovalRequired {
                            action_id,
                            name,
                            diff_preview,
                            ..
                        } => {
                            assert_eq!(name, "write_file");
                            let diff = diff_preview.as_ref().expect("F4 DiffPreview must exist");
                            assert!(diff.is_new_file);
                            assert!(diff.added_lines.iter().any(|l| l.contains("🚀")));
                            saw_diff = true;

                            let approve_res = client
                                .post(format!(
                                    "{}/v1/actions/{action_id}/respond",
                                    srv.base_url
                                ))
                                .bearer_auth(&srv.token)
                                .json(&HitlResponse::approve())
                                .send()
                                .await
                                .unwrap();
                            assert_eq!(approve_res.status(), 200);
                        }
                        AgentEvent::Token { content } => tokens.push_str(content),
                        AgentEvent::Complete { .. } => saw_complete = true,
                        _ => {}
                    }
                }
            }
        }
        if saw_complete {
            break;
        }
    }

    assert!(saw_diff);
    assert!(saw_complete);
    assert!(tokens.contains('—') && tokens.contains('🚀'));
    assert!(!tokens.contains('â'));

    let written = std::fs::read_to_string(srv.workspace.join("notes/hello.txt")).unwrap();
    assert_eq!(written, "UTF-8 clean — ’ “” 🚀\n");
}

#[tokio::test]
async fn daemon_crud_routes_config_sessions_workspace_memory_and_interrupt() {
    let srv = spawn_test_daemon().await;
    let client = Client::new();

    // 1. Config PATCH with URL normalization & MRU model
    let patched: Value = client
        .patch(format!("{}/v1/config", srv.base_url))
        .bearer_auth(&srv.token)
        .json(&json!({
            "context_mode": "high",
            "safety_mode": "auto",
            "provider_updates": {
                "magnitude": {
                    "url": "100.64.0.10",
                    "model": "LFM3-1.7B-QAD-Q4_0"
                }
            }
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(patched["config"]["context_mode"], "high");
    assert_eq!(patched["config"]["safety_mode"], "auto");
    assert_eq!(
        patched["config"]["providers"]["magnitude"]["url"],
        "http://100.64.0.10:10100/inference/v1"
    );
    assert_eq!(patched["active_model"], "LFM3-1.7B-QAD-Q4_0");

    // 2. Sessions CRUD (F3)
    let created: Value = client
        .post(format!("{}/v1/sessions", srv.base_url))
        .bearer_auth(&srv.token)
        .json(&json!({ "title": "Stage 4 Session" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let sid = created["id"].as_str().unwrap().to_string();

    let listed: Value = client
        .get(format!("{}/v1/sessions", srv.base_url))
        .bearer_auth(&srv.token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        listed["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["id"] == sid),
        "newly created session must appear in /v1/sessions list"
    );

    let rename_res = client
        .patch(format!("{}/v1/sessions/{sid}", srv.base_url))
        .bearer_auth(&srv.token)
        .json(&json!({ "title": "Renamed Session" }))
        .send()
        .await
        .unwrap();
    assert_eq!(rename_res.status(), 200);

    let act_res = client
        .post(format!("{}/v1/sessions/{sid}/activate", srv.base_url))
        .bearer_auth(&srv.token)
        .send()
        .await
        .unwrap();
    assert_eq!(act_res.status(), 200);

    let del_res: Value = client
        .delete(format!("{}/v1/sessions/{sid}", srv.base_url))
        .bearer_auth(&srv.token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(del_res["ok"], true);
    assert_ne!(del_res["active_session_id"], sid);

    // 3. Workspace Tree & Preview + Guard 403 check (F6)
    let tree: Value = client
        .get(format!("{}/v1/workspace/tree", srv.base_url))
        .bearer_auth(&srv.token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        tree["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|n| n["name"] == "readme.md")
    );

    let preview: Value = client
        .get(format!("{}/v1/workspace/preview?path=readme.md", srv.base_url))
        .bearer_auth(&srv.token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(preview["ok"], true);
    assert_eq!(preview["total_lines"], 2);

    let escaped = client
        .get(format!(
            "{}/v1/workspace/preview?path=../../etc/passwd",
            srv.base_url
        ))
        .bearer_auth(&srv.token)
        .send()
        .await
        .unwrap();
    assert_eq!(escaped.status(), 403);

    // 4. Memory query + clear
    let mems: Value = client
        .get(format!("{}/v1/memory?scope=all", srv.base_url))
        .bearer_auth(&srv.token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(mems["count"].as_u64().unwrap() > 0);

    let cleared: Value = client
        .post(format!("{}/v1/memory/clear", srv.base_url))
        .bearer_auth(&srv.token)
        .json(&json!({ "scope": "all" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(cleared["ok"], true);

    // 5. Mid-stream Interrupt
    let run_resp = client
        .post(format!("{}/v1/runs", srv.base_url))
        .bearer_auth(&srv.token)
        .json(&json!({ "prompt": "SLOW_INTERRUPT_TEST" }))
        .send()
        .await
        .unwrap();
    let int_res = client
        .post(format!("{}/v1/runs/interrupt", srv.base_url))
        .bearer_auth(&srv.token)
        .send()
        .await
        .unwrap();
    assert_eq!(int_res.status(), 200);

    let body_text = run_resp.text().await.unwrap();
    assert!(body_text.contains("\"interrupted\""));
}

#[tokio::test]
async fn daemon_serve_mode_cookie_auth_server_info_browse_and_static_web() {
    use local_agent_daemon::auth::AuthConfig;
    use local_agent_daemon::network::NetworkInfo;
    use local_agent_daemon::{build_router_with_options, DaemonRouterOptions};
    use std::net::SocketAddr;
    use std::sync::RwLock;

    let td = tempfile::tempdir().unwrap();
    let ws = td.path().join("workspace");
    let sub = ws.join("subproject");
    let web_dir = td.path().join("web_dist");
    std::fs::create_dir_all(&sub).unwrap();
    std::fs::create_dir_all(web_dir.join("assets")).unwrap();
    std::fs::write(
        web_dir.join("index.html"),
        "<!doctype html><html><body>Local-Agent-Rs Web — 🚀</body></html>",
    )
    .unwrap();
    std::fs::write(web_dir.join("assets/app.js"), "console.log('ok');").unwrap();

    let mut cfg = AppConfig::default();
    cfg.workspace.roots = vec![ws.clone()];
    cfg.workspace.output_dir = td.path().join("output");
    cfg.workspace.data_dir = td.path().join("data");
    cfg.workspace.log_dir = td.path().join("logs");
    let config_path = td.path().join("config.toml");
    cfg.save_atomic(&config_path).unwrap();

    let engine = Arc::new(
        AgentEngine::new(
            cfg,
            Some(td.path().join("data/memory.db")),
            Some(td.path().join("data/sessions.db")),
            false,
        )
        .unwrap(),
    );

    let initial_token = "stage5b_test_token_123456";
    let state = DaemonState {
        engine,
        config_path: Arc::new(config_path),
        token: Arc::new(initial_token.to_string()),
        shutdown: CancellationToken::new(),
    };

    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let opts = DaemonRouterOptions {
        auth: AuthConfig {
            token: Arc::new(RwLock::new(initial_token.to_string())),
            auto_auth_localhost: false,
        },
        web_dir: Some(web_dir),
        network: NetworkInfo {
            hostname: "test-host".into(),
            os: std::env::consts::OS.into(),
            tailscale_ip: Some("100.64.0.10".into()),
            tailscale_dns: Some("test-host.ts.net".into()),
        },
        bind_host: "0.0.0.0".into(),
        port,
        serve_mode: true,
    };

    let router = build_router_with_options(state, opts);
    tokio::spawn(async move {
        axum::serve(
            listener,
            router.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap();
    });

    let base = format!("http://127.0.0.1:{port}");
    let client = Client::new();

    // 1. Static SPA & assets served publicly with UTF-8 content-type
    let idx = client.get(format!("{base}/")).send().await.unwrap();
    assert_eq!(idx.status(), 200);
    assert!(idx
        .headers()
        .get("content-type")
        .unwrap()
        .to_str()
        .unwrap()
        .contains("utf-8"));
    assert!(idx.text().await.unwrap().contains("Local-Agent-Rs Web — 🚀"));

    let asset = client
        .get(format!("{base}/assets/app.js"))
        .send()
        .await
        .unwrap();
    assert_eq!(asset.status(), 200);
    assert!(asset.text().await.unwrap().contains("console.log"));

    // 2. Unauthenticated status -> false; wrong login -> 401
    let st_unauth: Value = client
        .get(format!("{base}/v1/auth/status"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(st_unauth["authenticated"], false);

    let bad_login = client
        .post(format!("{base}/v1/auth/login"))
        .json(&json!({ "token": "wrong" }))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_login.status(), 401);

    // 3. Valid login sets HttpOnly cookie that unlocks /v1/server/info and /v1/workspace/browse
    let ok_login = client
        .post(format!("{base}/v1/auth/login"))
        .json(&json!({ "token": initial_token }))
        .send()
        .await
        .unwrap();
    assert_eq!(ok_login.status(), 200);
    let set_cookie = ok_login
        .headers()
        .get("set-cookie")
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    assert!(set_cookie.contains("local_agent_session=") && set_cookie.contains("HttpOnly"));
    let cookie_pair = set_cookie.split(';').next().unwrap().to_string();

    let info: Value = client
        .get(format!("{base}/v1/server/info"))
        .header("cookie", &cookie_pair)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(info["tailscale_ip"], "100.64.0.10");
    assert_eq!(info["tailscale_url"], format!("http://100.64.0.10:{port}"));
    assert_eq!(info["web_ui_ready"], true);

    let browse: Value = client
        .get(format!(
            "{base}/v1/workspace/browse?path={}",
            ws.to_string_lossy()
        ))
        .header("cookie", &cookie_pair)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(browse["ok"], true);
    assert!(browse["directories"]
        .as_array()
        .unwrap()
        .iter()
        .any(|d| d["name"] == "subproject"));

    // 4. Token rotation updates auth cleanly
    let rot_resp = client
        .post(format!("{base}/v1/server/token/rotate"))
        .header("cookie", &cookie_pair)
        .json(&json!({ "token": "rotated_custom_pass_99" }))
        .send()
        .await
        .unwrap();
    assert_eq!(rot_resp.status(), 200);
    let rot_info: Value = rot_resp.json().await.unwrap();
    assert_eq!(rot_info["access_token"], "rotated_custom_pass_99");

    // Old cookie now rejected -> 401; new Bearer works -> 200
    let old_denied = client
        .get(format!("{base}/v1/state"))
        .header("cookie", &cookie_pair)
        .send()
        .await
        .unwrap();
    assert_eq!(old_denied.status(), 401);

    let new_ok = client
        .get(format!("{base}/v1/state"))
        .bearer_auth("rotated_custom_pass_99")
        .send()
        .await
        .unwrap();
    assert_eq!(new_ok.status(), 200);
}

#[tokio::test]
async fn v15_multi_session_isolation_local_lock_409_csrf_and_skills_api() {
    let srv = spawn_test_daemon().await;
    let client = Client::new();

    // Create two separate workspace folders to prove per-session workspace isolation
    let ws_a = srv._tempdir.path().join("project_alpha");
    let ws_b = srv._tempdir.path().join("project_beta");
    std::fs::create_dir_all(&ws_a).unwrap();
    std::fs::create_dir_all(&ws_b).unwrap();
    std::fs::write(ws_a.join("alpha.txt"), "alpha content").unwrap();
    std::fs::write(ws_b.join("beta.txt"), "beta content").unwrap();

    // Create Session A & Session B
    let sess_a: Value = client
        .post(format!("{}/v1/sessions", srv.base_url))
        .bearer_auth(&srv.token)
        .json(&json!({ "title": "Session Alpha" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let sid_a = sess_a["id"].as_str().unwrap().to_string();

    let sess_b: Value = client
        .post(format!("{}/v1/sessions", srv.base_url))
        .bearer_auth(&srv.token)
        .json(&json!({ "title": "Session Beta" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let sid_b = sess_b["id"].as_str().unwrap().to_string();

    // Assign independent workspaces to Session A and Session B
    let patch_a = client
        .patch(format!("{}/v1/sessions/{sid_a}/settings", srv.base_url))
        .bearer_auth(&srv.token)
        .json(&json!({ "workspace_root": ws_a.to_string_lossy() }))
        .send()
        .await
        .unwrap();
    assert_eq!(patch_a.status(), 200);

    let patch_b = client
        .patch(format!("{}/v1/sessions/{sid_b}/settings", srv.base_url))
        .bearer_auth(&srv.token)
        .json(&json!({ "workspace_root": ws_b.to_string_lossy() }))
        .send()
        .await
        .unwrap();
    assert_eq!(patch_b.status(), 200);

    // Verify each session's workspace tree is completely isolated
    let tree_a: Value = client
        .get(format!("{}/v1/workspace/tree?session_id={sid_a}", srv.base_url))
        .bearer_auth(&srv.token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(tree_a["nodes"].as_array().unwrap().iter().any(|n| n["name"] == "alpha.txt"));
    assert!(!tree_a["nodes"].as_array().unwrap().iter().any(|n| n["name"] == "beta.txt"));

    let tree_b: Value = client
        .get(format!("{}/v1/workspace/tree?session_id={sid_b}", srv.base_url))
        .bearer_auth(&srv.token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(tree_b["nodes"].as_array().unwrap().iter().any(|n| n["name"] == "beta.txt"));
    assert!(!tree_b["nodes"].as_array().unwrap().iter().any(|n| n["name"] == "alpha.txt"));

    // Start a slow local-model run on Session A -> acquires LocalGpuLock
    let run_a_resp = client
        .post(format!("{}/v1/runs", srv.base_url))
        .bearer_auth(&srv.token)
        .json(&json!({
            "prompt": "SLOW_INTERRUPT_TEST",
            "session_id": sid_a,
            "client_id": "laptop_tab"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(run_a_resp.status(), 200);

    // Session B trying to start a local-model run must get HTTP 409 Conflict (`local_model_busy`)
    let conflict_resp = client
        .post(format!("{}/v1/runs", srv.base_url))
        .bearer_auth(&srv.token)
        .json(&json!({
            "prompt": "Hello from Session B",
            "session_id": sid_b,
            "client_id": "phone_tab"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(conflict_resp.status(), 409);
    let conflict_json: Value = conflict_resp.json().await.unwrap();
    assert_eq!(conflict_json["code"], "local_model_busy");
    assert_eq!(conflict_json["lock"]["session_id"], sid_a);

    // Switch ONLY Session B to a Cloud provider (Gemini) -> runs concurrently (HTTP 200) without touching Session A!
    let switch_b = client
        .patch(format!("{}/v1/sessions/{sid_b}/settings", srv.base_url))
        .bearer_auth(&srv.token)
        .json(&json!({ "provider": "gemini" }))
        .send()
        .await
        .unwrap();
    assert_eq!(switch_b.status(), 200);

    // Set safety auto so Session B finishes immediately
    let _ = client
        .patch(format!("{}/v1/config", srv.base_url))
        .bearer_auth(&srv.token)
        .json(&json!({ "safety_mode": "auto" }))
        .send()
        .await
        .unwrap();

    let run_b_resp = client
        .post(format!("{}/v1/runs", srv.base_url))
        .bearer_auth(&srv.token)
        .json(&json!({
            "prompt": "Write beta note",
            "session_id": sid_b,
            "client_id": "phone_tab"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(run_b_resp.status(), 200);
    let run_b_text = run_b_resp.text().await.unwrap();
    assert!(run_b_text.contains("\"complete\""));
    // Verify Session B wrote inside ws_b (not ws_a!)
    assert!(ws_b.join("notes/hello.txt").exists());
    assert!(!ws_a.join("notes/hello.txt").exists());

    // Presence endpoint reports Session A holding the local lock; Force Stop releases it
    let pres: Value = client
        .get(format!("{}/v1/presence", srv.base_url))
        .bearer_auth(&srv.token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(pres["presence"]["local_lock"]["session_id"], sid_a);

    let force_stop: Value = client
        .post(format!("{}/v1/local-lock/force-stop", srv.base_url))
        .bearer_auth(&srv.token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(force_stop["ok"], true);
    assert_eq!(force_stop["stopped_session_id"], sid_a);
    let _ = run_a_resp.text().await;

    // Cross-site CSRF check: mutating request with Sec-Fetch-Site: cross-site must be rejected (403)
    let csrf_resp = client
        .post(format!("{}/v1/local-lock/release", srv.base_url))
        .header("cookie", format!("local_agent_session={}", srv.token))
        .header("sec-fetch-site", "cross-site")
        .send()
        .await
        .unwrap();
    assert_eq!(csrf_resp.status(), 403);

    // Skills API lists the 4 built-in skills and toggles one cleanly
    let skills: Value = client
        .get(format!("{}/v1/skills", srv.base_url))
        .bearer_auth(&srv.token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let arr = skills["skills"].as_array().unwrap();
    assert!(arr.len() >= 4, "Expected at least 4 built-in skills");
    assert!(arr.iter().any(|s| s["name"] == "long-form-writer" && s["enabled"] == true));

    let toggled: Value = client
        .patch(format!("{}/v1/skills/long-form-writer", srv.base_url))
        .bearer_auth(&srv.token)
        .json(&json!({ "enabled": false }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(toggled["skills"]
        .as_array()
        .unwrap()
        .iter()
        .any(|s| s["name"] == "long-form-writer" && s["enabled"] == false));
}
