use clap::Parser;
use local_agent_core::agents::engine::AgentEngine;
use local_agent_core::config::{expand_tilde, AppConfig};
use local_agent_daemon::auth::generate_token;
use local_agent_daemon::{build_router, DaemonState};
use serde_json::json;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::Arc;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Parser)]
#[command(name = "local-agent-daemon", version, about = "Authenticated HTTP/SSE daemon for Local Agent")]
struct Args {
    /// Path to config.toml
    #[arg(long)]
    config: Option<PathBuf>,
    /// Bind port (defaults to 0 = OS ephemeral port)
    #[arg(long, default_value_t = 0)]
    port: u16,
    /// Disable automatic shutdown when stdin reaches EOF
    #[arg(long, default_value_t = false)]
    no_stdin_watch: bool,
}

#[tokio::main]
async fn main() {
    // Route all diagnostic tracing exclusively to stderr so stdout carries ONLY the JSON handshake.
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn"));
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(filter)
        .init();

    let args = Args::parse();
    let config_path = args
        .config
        .map(|p| expand_tilde(&p))
        .unwrap_or_else(AppConfig::default_config_path);

    let cfg = match AppConfig::load(&config_path) {
        Ok(c) => c,
        Err(err) => {
            tracing::error!("Failed to load config from {}: {err}", config_path.display());
            std::process::exit(2);
        }
    };

    let engine = match AgentEngine::new(cfg, None, None, true) {
        Ok(e) => Arc::new(e),
        Err(err) => {
            tracing::error!("Failed to initialize AgentEngine: {err}");
            std::process::exit(2);
        }
    };

    let listener = match TcpListener::bind(("127.0.0.1", args.port)).await {
        Ok(l) => l,
        Err(err) => {
            tracing::error!("Failed to bind 127.0.0.1:{}: {err}", args.port);
            std::process::exit(3);
        }
    };

    let port = match listener.local_addr() {
        Ok(addr) => addr.port(),
        Err(err) => {
            tracing::error!("Failed to inspect local address: {err}");
            std::process::exit(3);
        }
    };

    let token = Arc::new(generate_token());
    let shutdown = CancellationToken::new();

    let state = DaemonState {
        engine: engine.clone(),
        config_path: Arc::new(config_path),
        token: token.clone(),
        shutdown: shutdown.clone(),
    };

    let app = build_router(state);

    // Emit single-line JSON readiness handshake on stdout, then flush immediately.
    let handshake = json!({
        "status": "ready",
        "port": port,
        "token": token.as_ref(),
        "version": env!("CARGO_PKG_VERSION"),
    });
    println!("{handshake}");
    let _ = std::io::stdout().flush();

    if !args.no_stdin_watch {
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

    let cancel_sig = shutdown.clone();
    let engine_sig = engine.clone();
    tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            engine_sig.interrupt();
            cancel_sig.cancel();
        }
    });

    if let Err(err) = axum::serve(listener, app)
        .with_graceful_shutdown(shutdown.cancelled_owned())
        .await
    {
        tracing::error!("Daemon HTTP server error: {err}");
        std::process::exit(4);
    }
}
