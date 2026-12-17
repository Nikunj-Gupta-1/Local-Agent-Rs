mod logger;
mod repl;
mod setup;
mod ui;

use clap::{Parser, Subcommand};
use local_agent_core::agents::engine::AgentEngine;
use local_agent_core::config::{expand_tilde, AppConfig};
use local_agent_core::providers::build_provider;
use local_agent_core::types::{AssistantMode, ContextMode, ProviderKind, SafetyMode};
use std::io::IsTerminal;
use std::path::PathBuf;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Parser)]
#[command(name = "local-agent", version, about = "Local-Agent-Rs terminal CLI")]
struct Cli {
    /// Path to config.toml
    #[arg(long, global = true)]
    config: Option<PathBuf>,
    /// Workspace root directory override
    #[arg(long, global = true)]
    workspace: Option<PathBuf>,
    /// Active provider override (magnitude, openrouter, openai_compatible, ollama, gemini)
    #[arg(long, global = true)]
    provider: Option<String>,
    /// Model identifier override
    #[arg(long, global = true)]
    model: Option<String>,
    /// Provider endpoint URL override
    #[arg(long, global = true)]
    url: Option<String>,
    /// Assistant mode (light, deep)
    #[arg(long, global = true)]
    assistant: Option<String>,
    /// Context mode (low, normal, high)
    #[arg(long, global = true)]
    mode: Option<String>,
    /// Safety mode (safe, auto, strict)
    #[arg(long, global = true)]
    safety: Option<String>,
    /// Disable thinking output and request flag
    #[arg(long, global = true, default_value_t = false)]
    no_thinking: bool,
    /// Disable Critic verification
    #[arg(long, global = true, default_value_t = false)]
    no_critic: bool,
    /// Skip interactive first-run setup wizard even if no config file exists
    #[arg(long, global = true, default_value_t = false)]
    no_prompt: bool,

    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Interactive chat REPL (default)
    Chat,
    /// Execute one prompt non-interactively
    Run {
        prompt: String,
        /// Emit newline-delimited JSON AgentEvents instead of formatted text
        #[arg(long, default_value_t = false)]
        json: bool,
        /// Automatically approve HITL requests
        #[arg(long, default_value_t = false)]
        auto_approve: bool,
    },
    /// Test connectivity and list models for the configured provider
    TestProvider,
    /// Inspect, search, or clear SQLite FTS5/vector memories
    Memory {
        #[command(subcommand)]
        action: MemoryCmd,
    },
}

#[derive(Debug, Subcommand)]
enum MemoryCmd {
    /// List stored memories
    List {
        #[arg(long, default_value_t = false)]
        all: bool,
        #[arg(long, default_value_t = 30)]
        limit: usize,
    },
    /// Search stored memories
    Search {
        query: String,
        #[arg(long, default_value_t = false)]
        all: bool,
        #[arg(long, default_value_t = 10)]
        limit: usize,
    },
    /// Clear stored memories
    Clear {
        #[arg(long, default_value_t = false)]
        all: bool,
    },
}

fn apply_overrides(cfg: &mut AppConfig, cli: &Cli) -> Result<(), String> {
    if let Some(ref ws) = cli.workspace {
        let expanded = expand_tilde(ws);
        if !expanded.is_dir() {
            return Err(format!(
                "Workspace directory does not exist: {}",
                expanded.display()
            ));
        }
        cfg.workspace.roots = vec![expanded];
    }

    if let Some(ref prov_raw) = cli.provider {
        let kind = ProviderKind::from_str_lossy(prov_raw)
            .ok_or_else(|| format!("Unknown provider '{prov_raw}'"))?;
        cfg.active_provider = kind;
    }

    let active = cfg.active_provider;
    if let Some(ref url_raw) = cli.url {
        cfg.set_provider_url(active, url_raw);
    }
    if let Some(ref model_raw) = cli.model {
        cfg.set_provider_model(active, model_raw, false);
    }
    if let Some(ref assist_raw) = cli.assistant {
        let a = AssistantMode::parse_lossy(assist_raw)
            .ok_or_else(|| format!("Unknown assistant mode '{assist_raw}' (use light or deep)"))?;
        cfg.assistant_mode = a;
    }
    if let Some(ref mode_raw) = cli.mode {
        let m = ContextMode::parse_lossy(mode_raw)
            .ok_or_else(|| format!("Unknown context mode '{mode_raw}'"))?;
        cfg.context_mode = m;
    }
    if let Some(ref safety_raw) = cli.safety {
        let s = SafetyMode::parse_lossy(safety_raw)
            .ok_or_else(|| format!("Unknown safety mode '{safety_raw}'"))?;
        cfg.safety_mode = s;
    }
    if cli.no_thinking {
        cfg.agents.enable_thinking = false;
    }
    if cli.no_critic {
        cfg.agents.critic_enabled = false;
    }

    cfg.normalize_all_urls();
    Ok(())
}

#[tokio::main]
async fn main() {
    let cli = Cli::parse();
    let config_path = cli
        .config
        .as_ref()
        .map(|p| expand_tilde(p))
        .unwrap_or_else(AppConfig::default_config_path);

    let config_existed = config_path.exists();
    let mut cfg = match AppConfig::load(&config_path) {
        Ok(c) => c,
        Err(err) => {
            eprintln!("Failed to load config from {}: {err}", config_path.display());
            std::process::exit(2);
        }
    };

    let is_chat = matches!(cli.command, None | Some(Commands::Chat));
    if is_chat && !config_existed && !cli.no_prompt && std::io::stdin().is_terminal() {
        setup::run_setup_wizard(&mut cfg, &config_path).await;
    }

    if let Err(err) = apply_overrides(&mut cfg, &cli) {
        eprintln!("Invalid CLI option: {err}");
        std::process::exit(2);
    }

    if let Some(Commands::TestProvider) = &cli.command {
        let prov = build_provider(&cfg, cfg.active_provider);
        let res = prov.test_connection(CancellationToken::new()).await;
        println!(
            "{}: {} ({} model(s))",
            prov.label(),
            res.message,
            res.models.len()
        );
        for m in res.models.iter().take(20) {
            println!("  - {m}");
        }
        std::process::exit(if res.ok { 0 } else { 1 });
    }

    let log_dir = cfg.resolved_log_dir();
    let engine = match AgentEngine::new(cfg.clone(), None, None, false) {
        Ok(e) => e,
        Err(err) => {
            eprintln!("Failed to initialize AgentEngine: {err}");
            std::process::exit(2);
        }
    };

    match cli.command {
        None | Some(Commands::Chat) => {
            repl::run_repl(&engine, &config_path, &log_dir).await;
        }
        Some(Commands::Run {
            prompt,
            json,
            auto_approve,
        }) => {
            let code = repl::run_single_prompt(&engine, &prompt, json, auto_approve, &log_dir).await;
            std::process::exit(code);
        }
        Some(Commands::Memory { action }) => {
            handle_memory_cmd(&engine, &cfg, action).await;
        }
        Some(Commands::TestProvider) => unreachable!(),
    }
}

async fn handle_memory_cmd(engine: &AgentEngine, cfg: &AppConfig, action: MemoryCmd) {
    let store = engine.memory_store();
    let ws = cfg
        .resolved_workspace_roots()
        .first()
        .map(|p| p.to_string_lossy().into_owned());

    match action {
        MemoryCmd::List { all, limit } => {
            let scope = if all { None } else { ws.as_deref() };
            match store.list_memories(scope, limit) {
                Ok(items) => {
                    for m in items {
                        println!("[{}] ({}) {}", m.cite_id, m.category, m.content);
                    }
                }
                Err(e) => {
                    eprintln!("Error listing memory: {e}");
                    std::process::exit(1);
                }
            }
        }
        MemoryCmd::Search { query, all, limit } => {
            let scope = if all { None } else { ws.as_deref() };
            match store.query_memories(&query, scope, limit, 0.05).await {
                Ok(items) => {
                    for m in items {
                        println!(
                            "[{}] ({:.2}) [{}] {}",
                            m.cite_id,
                            m.score.unwrap_or(0.0),
                            m.category,
                            m.content
                        );
                    }
                }
                Err(e) => {
                    eprintln!("Error searching memory: {e}");
                    std::process::exit(1);
                }
            }
        }
        MemoryCmd::Clear { all } => {
            let scope = if all { None } else { ws.as_deref() };
            match store.clear_memories(scope) {
                Ok(n) => println!("Cleared {n} memory item(s)."),
                Err(e) => {
                    eprintln!("Error clearing memory: {e}");
                    std::process::exit(1);
                }
            }
        }
    }
}
