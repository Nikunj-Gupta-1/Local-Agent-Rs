use crate::logger::SessionLogger;
use crate::ui::{print_banner, print_diff_preview, AnsiPalette, StreamRenderer};
use local_agent_core::agents::engine::AgentEngine;
use local_agent_core::types::{
    AgentEvent, ClassifierMode, ContextMode, HitlResponse, ProviderKind, SafetyMode,
};
use std::io::{self, BufRead, IsTerminal, Write};
use std::path::Path;
use tokio::sync::mpsc;

/// Spawns one persistent stdin line reader thread so Ctrl+C racing never orphans duplicate blocking reads.
fn spawn_stdin_reader() -> mpsc::UnboundedReceiver<Option<String>> {
    let (tx, rx) = mpsc::unbounded_channel();
    std::thread::spawn(move || {
        let stdin = io::stdin();
        let mut locked = stdin.lock();
        loop {
            let mut line = String::new();
            match locked.read_line(&mut line) {
                Ok(0) => {
                    let _ = tx.send(None);
                    break;
                }
                Ok(_) => {
                    let trimmed = line.trim_end_matches(&['\r', '\n'][..]).to_string();
                    if tx.send(Some(trimmed)).is_err() {
                        break;
                    }
                }
                Err(_) => {
                    let _ = tx.send(None);
                    break;
                }
            }
        }
    });
    rx
}

async fn read_line_or_ctrl_c(
    stdin_rx: Option<&mut mpsc::UnboundedReceiver<Option<String>>>,
    prompt_str: &str,
    engine: &AgentEngine,
) -> Option<String> {
    print!("{prompt_str}");
    let _ = io::stdout().flush();
    let rx = stdin_rx?;
    tokio::select! {
        res = rx.recv() => {
            match res {
                Some(Some(line)) => Some(line),
                _ => None,
            }
        }
        _ = tokio::signal::ctrl_c() => {
            engine.interrupt();
            None
        }
    }
}

async fn handle_hitl_event(
    engine: &AgentEngine,
    ev: &AgentEvent,
    auto_approve: bool,
    interactive: bool,
    stdin_rx: Option<&mut mpsc::UnboundedReceiver<Option<String>>>,
    pal: AnsiPalette,
) {
    match ev {
        AgentEvent::ToolApprovalRequired {
            action_id,
            name,
            args,
            diff_preview,
        } => {
            println!();
            println!(
                "  {} Tool '{}' requests approval",
                pal.yellow("[HITL]"),
                pal.bold(name)
            );
            println!("  Args: {}", pal.dim(&args.to_string()));
            if let Some(diff) = diff_preview {
                print_diff_preview(diff, pal);
            }
            if auto_approve {
                println!("  {}", pal.green("[auto-approved]"));
                engine.submit_hitl_response(action_id, HitlResponse::approve());
                return;
            }
            if !interactive {
                println!("  {}", pal.red("[non-interactive: denied]"));
                engine.submit_hitl_response(
                    action_id,
                    HitlResponse::reject(Some("Non-interactive mode denied action".to_string())),
                );
                return;
            }
            let reply = read_line_or_ctrl_c(
                stdin_rx,
                "  Approve? [y/N or type feedback to reject]: ",
                engine,
            )
            .await;
            let resp = parse_approval_reply(reply.as_deref());
            engine.submit_hitl_response(action_id, resp);
        }
        AgentEvent::PlanApprovalRequired {
            action_id,
            complexity,
            reasoning,
            subtasks,
        } => {
            println!();
            println!(
                "  {} Plan Approval ({complexity}): {reasoning}",
                pal.yellow("[HITL]")
            );
            for st in subtasks {
                println!("    ○ [{}] {}: {}", st.id, st.title, st.scope);
            }
            if auto_approve {
                engine.submit_hitl_response(action_id, HitlResponse::approve());
                return;
            }
            if !interactive {
                engine.submit_hitl_response(
                    action_id,
                    HitlResponse::reject(Some("Non-interactive mode denied plan".to_string())),
                );
                return;
            }
            let reply = read_line_or_ctrl_c(
                stdin_rx,
                "  Approve plan? [Y/n or type revision feedback]: ",
                engine,
            )
            .await;
            let resp = match reply.as_deref().map(str::trim) {
                None => HitlResponse::cancelled(),
                Some("") | Some("y") | Some("Y") | Some("yes") => HitlResponse::approve(),
                Some("n") | Some("N") | Some("no") => HitlResponse::reject(None),
                Some(fb) => HitlResponse::reject(Some(fb.to_string())),
            };
            engine.submit_hitl_response(action_id, resp);
        }
        AgentEvent::AskUser {
            action_id,
            question,
        } => {
            println!();
            println!("  {} {question}", pal.cyan("[question]"));
            if !interactive {
                engine.submit_hitl_response(
                    action_id,
                    HitlResponse::answer("Proceed with your best judgment."),
                );
                return;
            }
            let reply = read_line_or_ctrl_c(stdin_rx, "  Your answer: ", engine).await;
            match reply {
                Some(ans) => {
                    engine.submit_hitl_response(action_id, HitlResponse::answer(ans));
                }
                None => {
                    engine.submit_hitl_response(action_id, HitlResponse::cancelled());
                }
            }
        }
        _ => {}
    }
}

fn parse_approval_reply(raw: Option<&str>) -> HitlResponse {
    match raw.map(str::trim) {
        None => HitlResponse::cancelled(),
        Some(s) if matches!(s.to_ascii_lowercase().as_str(), "y" | "yes" | "ok" | "approve") => {
            HitlResponse::approve()
        }
        Some("") | Some("n") | Some("N") | Some("no") => HitlResponse::reject(None),
        Some(feedback) => HitlResponse::reject(Some(feedback.to_string())),
    }
}

/// Execute a single non-interactive prompt (`local-agent-cli run "..."`).
pub async fn run_single_prompt(
    engine: &AgentEngine,
    prompt: &str,
    json_output: bool,
    auto_approve: bool,
    log_dir: &Path,
) -> i32 {
    let pal = AnsiPalette::detect();
    let cfg = engine.config_snapshot();
    let interactive = !json_output && io::stdin().is_terminal();
    let mut stdin_rx = if interactive {
        Some(spawn_stdin_reader())
    } else {
        None
    };

    let mut logger = SessionLogger::open(log_dir, &engine.active_session_id());
    let mut renderer = StreamRenderer::new(cfg.agents.enable_thinking);
    let (_run_id, mut rx) = engine.start_run(prompt.to_string(), None);

    let mut exit_code = 0i32;
    let mut interrupted = false;

    loop {
        tokio::select! {
            ev_opt = rx.recv() => {
                let Some(ev) = ev_opt else {
                    break;
                };
                logger.log_event(&ev);
                if json_output {
                    if let Ok(line) = serde_json::to_string(&ev) {
                        println!("{line}");
                    }
                } else {
                    renderer.render(&ev, pal);
                }

                match &ev {
                    AgentEvent::ToolApprovalRequired { .. }
                    | AgentEvent::PlanApprovalRequired { .. }
                    | AgentEvent::AskUser { .. } => {
                        handle_hitl_event(
                            engine,
                            &ev,
                            auto_approve || cfg.safety_mode == SafetyMode::Auto,
                            interactive,
                            stdin_rx.as_mut(),
                            pal,
                        )
                        .await;
                    }
                    AgentEvent::Interrupted { .. } => {
                        exit_code = 130;
                    }
                    AgentEvent::Error { .. } if exit_code == 0 => {
                        exit_code = 1;
                    }
                    _ => {}
                }
            }
            _ = tokio::signal::ctrl_c(), if !interrupted => {
                interrupted = true;
                exit_code = 130;
                engine.interrupt();
            }
        }
    }

    renderer.close_open_streams();
    exit_code
}

/// Interactive REPL with slash commands and instant Ctrl+C cancellation.
pub async fn run_repl(engine: &AgentEngine, config_path: &Path, log_dir: &Path) {
    let pal = AnsiPalette::detect();
    let cfg = engine.config_snapshot();
    print_banner(&cfg, &engine.active_session_id(), pal);

    let mut stdin_rx = spawn_stdin_reader();

    loop {
        print!("{} ", pal.bold("you>"));
        let _ = io::stdout().flush();

        let line_opt = tokio::select! {
            msg = stdin_rx.recv() => msg.flatten(),
            _ = tokio::signal::ctrl_c() => {
                println!("\n{}", pal.dim("Use /exit or Ctrl+D to quit."));
                continue;
            }
        };

        let Some(raw) = line_opt else {
            println!();
            break;
        };

        let input = raw.trim();
        if input.is_empty() {
            continue;
        }

        if input.starts_with('/') {
            if handle_slash_command(engine, config_path, input, pal).await {
                break;
            }
            continue;
        }

        let cfg = engine.config_snapshot();
        let mut logger = SessionLogger::open(log_dir, &engine.active_session_id());
        let mut renderer = StreamRenderer::new(cfg.agents.enable_thinking);
        let (_run_id, mut rx) = engine.start_run(input.to_string(), None);
        let mut sent_cancel = false;

        loop {
            tokio::select! {
                ev_opt = rx.recv() => {
                    let Some(ev) = ev_opt else {
                        break;
                    };
                    logger.log_event(&ev);
                    renderer.render(&ev, pal);
                    match &ev {
                        AgentEvent::ToolApprovalRequired { .. }
                        | AgentEvent::PlanApprovalRequired { .. }
                        | AgentEvent::AskUser { .. } => {
                            handle_hitl_event(
                                engine,
                                &ev,
                                cfg.safety_mode == SafetyMode::Auto,
                                true,
                                Some(&mut stdin_rx),
                                pal,
                            )
                            .await;
                        }
                        _ => {}
                    }
                }
                _ = tokio::signal::ctrl_c(), if !sent_cancel => {
                    sent_cancel = true;
                    engine.interrupt();
                }
            }
        }
        renderer.close_open_streams();
        println!();
    }
}

async fn handle_slash_command(
    engine: &AgentEngine,
    config_path: &Path,
    input: &str,
    pal: AnsiPalette,
) -> bool {
    let mut parts = input.splitn(3, char::is_whitespace);
    let cmd = parts.next().unwrap_or("");
    let arg1 = parts.next().unwrap_or("").trim();
    let arg2 = parts.next().unwrap_or("").trim();

    match cmd {
        "/exit" | "/quit" => return true,
        "/help" => {
            println!("Slash commands:");
            println!("  /new | /reset                Start a fresh session");
            println!("  /mode <low|normal|high>      Switch context budget");
            println!("  /safety <safe|auto|strict>   Switch HITL safety level");
            println!("  /thinking <on|off>           Toggle reasoning output & kwargs");
            println!("  /critic <on|off>             Toggle Critic verification");
            println!("  /plan <auto|always|direct>   Switch route classifier");
            println!("  /model [name]                Show or switch active model");
            println!("  /provider [name]             Show or switch active provider");
            println!("  /sessions [load <id>|del <id>] List, load, or delete saved sessions");
            println!("  /memory [list|search <q>|clear] Inspect long-term RAG memory");
            println!("  /exit | /quit                Exit CLI");
        }
        "/new" | "/reset" => {
            let sid = engine.reset_session();
            println!("  {}", pal.green(&format!("Started fresh session: {sid}")));
        }
        "/mode" => {
            if let Some(m) = ContextMode::parse_lossy(arg1) {
                engine.set_context_mode(m);
                let _ = engine.config_snapshot().save_atomic(config_path);
                println!("  Context mode -> {}", m.label());
            } else {
                println!("  Usage: /mode <low|normal|high> (current: {})", engine.config_snapshot().context_mode.label());
            }
        }
        "/safety" => {
            if let Some(s) = SafetyMode::parse_lossy(arg1) {
                engine.set_safety_mode(s);
                let _ = engine.config_snapshot().save_atomic(config_path);
                println!("  Safety mode -> {}", s.as_str());
            } else {
                println!("  Usage: /safety <safe|auto|strict> (current: {})", engine.config_snapshot().safety_mode.as_str());
            }
        }
        "/thinking" => match arg1.to_ascii_lowercase().as_str() {
            "on" | "true" | "1" => {
                engine.set_thinking_enabled(true);
                let _ = engine.config_snapshot().save_atomic(config_path);
                println!("  Thinking -> on");
            }
            "off" | "false" | "0" => {
                engine.set_thinking_enabled(false);
                let _ = engine.config_snapshot().save_atomic(config_path);
                println!("  Thinking -> off");
            }
            _ => println!(
                "  Usage: /thinking <on|off> (current: {})",
                if engine.config_snapshot().agents.enable_thinking { "on" } else { "off" }
            ),
        },
        "/critic" => match arg1.to_ascii_lowercase().as_str() {
            "on" | "true" | "1" => {
                engine.set_critic_enabled(true);
                let _ = engine.config_snapshot().save_atomic(config_path);
                println!("  Critic -> on");
            }
            "off" | "false" | "0" => {
                engine.set_critic_enabled(false);
                let _ = engine.config_snapshot().save_atomic(config_path);
                println!("  Critic -> off");
            }
            _ => println!(
                "  Usage: /critic <on|off> (current: {})",
                if engine.config_snapshot().agents.critic_enabled { "on" } else { "off" }
            ),
        },
        "/plan" => {
            let mut cfg = engine.config_snapshot();
            match arg1.to_ascii_lowercase().as_str() {
                "auto" => {
                    cfg.agents.classifier_mode = ClassifierMode::Auto;
                    engine.update_config(cfg.clone());
                    let _ = cfg.save_atomic(config_path);
                    println!("  Classifier -> auto");
                }
                "always" => {
                    cfg.agents.classifier_mode = ClassifierMode::AlwaysPlan;
                    engine.update_config(cfg.clone());
                    let _ = cfg.save_atomic(config_path);
                    println!("  Classifier -> always_plan");
                }
                "direct" => {
                    cfg.agents.classifier_mode = ClassifierMode::DirectOnly;
                    engine.update_config(cfg.clone());
                    let _ = cfg.save_atomic(config_path);
                    println!("  Classifier -> direct_only");
                }
                _ => println!("  Usage: /plan <auto|always|direct>"),
            }
        }
        "/model" => {
            let mut cfg = engine.config_snapshot();
            let active = cfg.active_provider;
            if arg1.is_empty() {
                let model = &cfg.provider_settings(active).model;
                println!("  Active model ({}): {model}", active.display_name());
                for m in cfg.saved_models(active, &[]) {
                    println!("    - {m}");
                }
            } else {
                let chosen = cfg.set_provider_model(active, arg1, true);
                engine.update_config(cfg.clone());
                let _ = cfg.save_atomic(config_path);
                println!("  Model -> {chosen}");
            }
        }
        "/provider" => {
            if arg1.is_empty() {
                let cur = engine.config_snapshot().active_provider;
                println!("  Active provider: {}", cur.display_name());
                for p in ProviderKind::ALL {
                    println!("    - {} ({})", p.as_str(), p.display_name());
                }
            } else if let Some(kind) = ProviderKind::from_str_lossy(arg1) {
                engine.set_provider(kind);
                let _ = engine.config_snapshot().save_atomic(config_path);
                println!("  Provider -> {}", kind.display_name());
            } else {
                println!("  Unknown provider '{arg1}'");
            }
        }
        "/sessions" => {
            if arg1 == "load" && !arg2.is_empty() {
                if let Some(rec) = engine.load_session(arg2) {
                    println!("  Loaded session '{}' ({} msgs)", rec.summary.title, rec.history.len());
                } else {
                    println!("  Session '{arg2}' not found");
                }
            } else if (arg1 == "delete" || arg1 == "del") && !arg2.is_empty() {
                let deleted = engine.session_store().delete_session(arg2).unwrap_or(false);
                println!("  Delete session '{arg2}': {deleted}");
            } else {
                let cur = engine.active_session_id();
                let sessions = engine.list_sessions(20);
                if sessions.is_empty() {
                    println!("  No saved sessions yet.");
                } else {
                    for s in sessions {
                        let mark = if s.id == cur { "*" } else { " " };
                        println!("  {mark} {}  {} ({} msgs)", s.id, s.title, s.message_count);
                    }
                }
            }
        }
        "/memory" => {
            let store = engine.memory_store();
            let ws = engine
                .config_snapshot()
                .resolved_workspace_roots()
                .first()
                .map(|p| p.to_string_lossy().into_owned());
            match arg1 {
                "clear" => {
                    let count = store.clear_memories(ws.as_deref()).unwrap_or(0);
                    println!("  Cleared {count} project memories.");
                }
                "search" => {
                    if arg2.is_empty() {
                        println!("  Usage: /memory search <query>");
                    } else {
                        match store.query_memories(arg2, ws.as_deref(), 10, 0.05).await {
                            Ok(items) => {
                                for m in items {
                                    println!(
                                        "  [{}] ({:.2}) [{}] {}",
                                        m.cite_id,
                                        m.score.unwrap_or(0.0),
                                        m.category,
                                        m.content
                                    );
                                }
                            }
                            Err(e) => println!("  Memory search error: {e}"),
                        }
                    }
                }
                _ => {
                    for m in store.list_memories(ws.as_deref(), 20).unwrap_or_default() {
                        println!("  [{}] [{}] {}", m.cite_id, m.category, m.content);
                    }
                }
            }
        }
        _ => println!("  Unknown command '{cmd}'. Type /help for options."),
    }
    false
}
