use crate::auth::{generate_remote_token, generate_token, AuthConfig};
use crate::network::detect_network_info;
use crate::static_web::discover_web_dist;
use crate::{build_router_with_options, DaemonRouterOptions, DaemonState};
use clap::Parser;
use local_agent_core::agents::engine::AgentEngine;
use local_agent_core::config::{expand_tilde, AppConfig};
use serde_json::json;
use std::io::{Read, Write};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, RwLock};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Parser)]
#[command(
    name = "local-agent-daemon",
    version,
    about = "Authenticated HTTP/SSE daemon & Tailscale-ready remote Web GUI host for Local Agent"
)]
pub struct DaemonArgs {
    /// Path to config.toml
    #[arg(long)]
    pub config: Option<PathBuf>,

    /// Run as a persistent remote workspace + Web GUI server (accessible locally & over Tailscale)
    #[arg(long, default_value_t = false)]
    pub serve: bool,

    /// Bind host address (default: 0.0.0.0 in --serve mode, 127.0.0.1 in sidecar mode)
    #[arg(long)]
    pub bind: Option<String>,

    /// Bind port (default: config server.port [7860] in --serve mode, 0 ephemeral in sidecar mode)
    #[arg(long)]
    pub port: Option<u16>,

    /// Explicit access token override (or set LOCAL_AGENT_TOKEN env var)
    #[arg(long)]
    pub token: Option<String>,

    /// Explicit path to built web/dist frontend directory
    #[arg(long)]
    pub web_dir: Option<PathBuf>,

    /// Optional PID file path (defaults to <data_dir>/daemon.pid in --serve mode)
    #[arg(long)]
    pub pid_file: Option<PathBuf>,

    /// Disable seamless localhost auto-auth in --serve mode (require token even on 127.0.0.1)
    #[arg(long, default_value_t = false)]
    pub no_localhost_auto_auth: bool,

    /// Disable automatic shutdown when stdin reaches EOF (automatically true in --serve mode)
    #[arg(long, default_value_t = false)]
    pub no_stdin_watch: bool,
}

/// Shared daemon entrypoint used by both `local-agent-daemon` (console/sidecar)
/// and `local-agent-service` (windowless Windows background service).
pub async fn run_daemon(args: DaemonArgs, headless_service: bool) {
    let config_path = args
        .config
        .map(|p| expand_tilde(&p))
        .unwrap_or_else(AppConfig::default_config_path);

    let mut cfg = match AppConfig::load(&config_path) {
        Ok(c) => c,
        Err(err) => {
            log_line(
                headless_service,
                None,
                &format!("ERROR: Failed to load config from {}: {err}", config_path.display()),
            );
            std::process::exit(2);
        }
    };

    let serve_mode = args.serve || headless_service;
    let data_dir = cfg.resolved_data_dir();
    let log_file = if headless_service {
        let log_dir = data_dir.join("logs");
        let _ = std::fs::create_dir_all(&log_dir);
        Some(log_dir.join("service.log"))
    } else {
        None
    };

    let bind_host = args.bind.unwrap_or_else(|| {
        if serve_mode {
            if cfg.server.bind_host.trim().is_empty() {
                "0.0.0.0".to_string()
            } else {
                cfg.server.bind_host.clone()
            }
        } else {
            "127.0.0.1".to_string()
        }
    });

    let default_port = if serve_mode {
        if cfg.server.port == 0 { 7860 } else { cfg.server.port }
    } else {
        0
    };
    let requested_port = args.port.unwrap_or(default_port);

    let env_token = std::env::var("LOCAL_AGENT_TOKEN")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let token_str = if let Some(t) = args.token.filter(|s| !s.trim().is_empty()) {
        t.trim().to_string()
    } else if let Some(t) = env_token {
        t
    } else if serve_mode {
        if cfg.server.access_token.trim().is_empty() {
            let fresh = generate_remote_token();
            cfg.server.access_token = fresh.clone();
            if let Err(err) = cfg.save_atomic(&config_path) {
                log_line(
                    headless_service,
                    log_file.as_deref(),
                    &format!("WARN: Could not persist generated access token: {err}"),
                );
            }
            fresh
        } else {
            cfg.server.access_token.trim().to_string()
        }
    } else {
        generate_token()
    };

    let auto_auth_localhost =
        serve_mode && cfg.server.auto_auth_localhost && !args.no_localhost_auto_auth;

    let pid_file_path = args.pid_file.or_else(|| {
        if serve_mode {
            Some(data_dir.join("daemon.pid"))
        } else {
            None
        }
    });

    let engine = match AgentEngine::new(cfg, None, None, false) {
        Ok(e) => Arc::new(e),
        Err(err) => {
            log_line(
                headless_service,
                log_file.as_deref(),
                &format!("ERROR: Failed to initialize AgentEngine: {err}"),
            );
            std::process::exit(2);
        }
    };

    let listener = match TcpListener::bind((bind_host.as_str(), requested_port)).await {
        Ok(l) => l,
        Err(err) => {
            log_line(
                headless_service,
                log_file.as_deref(),
                &format!("ERROR: Failed to bind {bind_host}:{requested_port}: {err}"),
            );
            std::process::exit(3);
        }
    };

    let port = match listener.local_addr() {
        Ok(addr) => addr.port(),
        Err(err) => {
            log_line(
                headless_service,
                log_file.as_deref(),
                &format!("ERROR: Failed to inspect local address: {err}"),
            );
            std::process::exit(3);
        }
    };

    let network = detect_network_info();
    let web_dir = discover_web_dist(args.web_dir.as_deref());
    let token_arc = Arc::new(token_str.clone());
    let shutdown = CancellationToken::new();

    let state = DaemonState {
        engine: engine.clone(),
        config_path: Arc::new(config_path),
        token: token_arc,
        shutdown: shutdown.clone(),
    };

    let opts = DaemonRouterOptions {
        auth: AuthConfig {
            token: Arc::new(RwLock::new(token_str.clone())),
            auto_auth_localhost,
        },
        web_dir: web_dir.clone(),
        network: network.clone(),
        bind_host: bind_host.clone(),
        port,
        serve_mode,
    };

    let app = build_router_with_options(state, opts);

    if let Some(ref pid_path) = pid_file_path {
        if let Some(parent) = pid_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let pid_meta = json!({
            "pid": std::process::id(),
            "port": port,
            "bind_host": bind_host,
            "local_url": format!("http://127.0.0.1:{port}"),
            "tailscale_url": network.tailscale_ip.as_ref().map(|ip| format!("http://{ip}:{port}")),
            "headless_service": headless_service,
        });
        let _ = std::fs::write(pid_path, pid_meta.to_string());
    }

    if !headless_service {
        // Emit single-line JSON readiness handshake on stdout, then flush immediately.
        let handshake = json!({
            "status": "ready",
            "mode": if serve_mode { "serve" } else { "sidecar" },
            "bind_host": bind_host,
            "port": port,
            "token": token_str,
            "local_url": format!("http://127.0.0.1:{port}"),
            "tailscale_url": network.tailscale_ip.as_ref().map(|ip| format!("http://{ip}:{port}")),
            "web_ui_ready": web_dir.is_some(),
            "version": env!("CARGO_PKG_VERSION"),
        });
        println!("{handshake}");
        let _ = std::io::stdout().flush();
    }

    if serve_mode {
        let mut msg = format!(
            "Local-Agent-Rs Workspace Server v{} ready (PID {})\n  Local:     http://127.0.0.1:{port}",
            env!("CARGO_PKG_VERSION"),
            std::process::id()
        );
        if let Some(ref ip) = network.tailscale_ip {
            msg.push_str(&format!("\n  Tailscale: http://{ip}:{port}"));
        }
        if let Some(ref dns) = network.tailscale_dns {
            msg.push_str(&format!("\n  MagicDNS:  http://{dns}:{port}"));
        }
        if let Some(ref wd) = web_dir {
            msg.push_str(&format!("\n  Web GUI:   {}", wd.display()));
        }
        log_line(headless_service, log_file.as_deref(), &msg);
    }

    if !serve_mode && !args.no_stdin_watch {
        let cancel_stdin = shutdown.clone();
        let engine_stdin = engine.clone();
        std::thread::spawn(move || {
            let mut stdin = std::io::stdin();
            let mut buf = [0u8; 64];
            loop {
                match stdin.read(&mut buf) {
                    Ok(0) | Err(_) => {
                        engine_stdin.interrupt();
                        cancel_stdin.cancel();
                        break;
                    }
                    Ok(_) => {}
                }
            }
        });
    }

    // Register OS termination signal handlers unconditionally (including headless service mode)
    {
        let cancel_sig = shutdown.clone();
        let engine_sig = engine.clone();
        tokio::spawn(async move {
            #[cfg(unix)]
            {
                use tokio::signal::unix::{signal, SignalKind};
                let mut sighup = signal(SignalKind::hangup()).ok();
                let mut sigterm = signal(SignalKind::terminate()).ok();
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => {}
                    _ = async {
                        if let Some(ref mut s) = sighup {
                            s.recv().await;
                        } else {
                            std::future::pending::<()>().await;
                        }
                    } => {}
                    _ = async {
                        if let Some(ref mut s) = sigterm {
                            s.recv().await;
                        } else {
                            std::future::pending::<()>().await;
                        }
                    } => {}
                }
                engine_sig.interrupt_all();
                cancel_sig.cancel();
            }

            #[cfg(not(unix))]
            {
                if tokio::signal::ctrl_c().await.is_ok() {
                    engine_sig.interrupt_all();
                    cancel_sig.cancel();
                }
            }
        });
    }

    let _voice_guard = if serve_mode && engine.config_snapshot().voice.enabled {
        spawn_local_voice_worker(&data_dir, shutdown.clone(), headless_service, log_file.clone())
    } else {
        None
    };

    let serve_result = axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown.cancelled_owned())
    .await;

    if let Some(ref pid_path) = pid_file_path {
        let _ = std::fs::remove_file(pid_path);
    }

    if let Err(err) = serve_result {
        log_line(
            headless_service,
            log_file.as_deref(),
            &format!("ERROR: Daemon HTTP server error: {err}"),
        );
        std::process::exit(4);
    }
    log_line(headless_service, log_file.as_deref(), "Daemon shut down cleanly.");
}

fn discover_voice_server_script() -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("scripts").join("voice-server").join("server.py"));
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        for up in [
            dir.to_path_buf(),
            dir.join(".."),
            dir.join("..").join(".."),
        ] {
            candidates.push(up.join("scripts").join("voice-server").join("server.py"));
        }
    }
    candidates.into_iter().find(|p| p.is_file())
}

fn spawn_local_voice_worker(
    data_dir: &std::path::Path,
    shutdown: CancellationToken,
    headless_service: bool,
    log_file: Option<PathBuf>,
) -> Option<tokio::task::JoinHandle<()>> {
    #[cfg(windows)]
    let venv_py = data_dir.join("voice-venv").join("Scripts").join("python.exe");
    #[cfg(not(windows))]
    let venv_py = data_dir.join("voice-venv").join("bin").join("python");

    if !venv_py.is_file() {
        return None;
    }
    let script = discover_voice_server_script()?;
    log_line(
        headless_service,
        log_file.as_deref(),
        &format!(
            "Starting local CPU Voice Worker ({} {})...",
            venv_py.display(),
            script.display()
        ),
    );

    Some(tokio::spawn(async move {
        let mut cmd = tokio::process::Command::new(&venv_py);
        cmd.arg(&script)
            .env("CUDA_VISIBLE_DEVICES", "")
            .env("ORT_DISABLE_CUDA", "1")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true);
        #[cfg(windows)]
        {
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        let Ok(mut child) = cmd.spawn() else {
            return;
        };
        tokio::select! {
            _ = shutdown.cancelled() => {
                let _ = child.kill().await;
            }
            _ = child.wait() => {}
        }
    }))
}

fn log_line(headless_service: bool, log_file: Option<&std::path::Path>, msg: &str) {
    if headless_service {
        if let Some(path) = log_file
            && let Ok(mut f) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
        {
            let ts = chrono::Local::now().format("%Y-%m-%d %H:%M:%S");
            let _ = writeln!(f, "[{ts}] {msg}");
        }
    } else {
        eprintln!("{msg}");
    }
}
