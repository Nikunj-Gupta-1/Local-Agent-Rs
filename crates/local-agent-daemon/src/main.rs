use clap::Parser;
use local_agent_daemon::runner::{run_daemon, DaemonArgs};

#[tokio::main]
async fn main() {
    // Route diagnostic tracing to stderr so stdout stays clean for JSON readiness handshakes.
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn"));
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(filter)
        .init();

    let args = DaemonArgs::parse();
    run_daemon(args, false).await;
}
