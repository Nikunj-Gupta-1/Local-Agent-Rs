#![cfg_attr(windows, windows_subsystem = "windows")]

use clap::Parser;
use local_agent_daemon::runner::{run_daemon, DaemonArgs};

#[tokio::main]
async fn main() {
    let mut args = DaemonArgs::parse();
    args.serve = true;
    args.no_stdin_watch = true;
    run_daemon(args, true).await;
}
