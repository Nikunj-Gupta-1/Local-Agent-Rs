use crate::logger::SessionLogger;
use crate::ui::{print_banner, print_diff_preview, AnsiPalette, StreamRenderer};
use local_agent_core::agents::engine::AgentEngine;
use local_agent_core::config::expand_tilde;
use local_agent_core::skills::{import_from_github, import_skills_from_dir, SkillRegistry};
use local_agent_core::types::{
    AgentEvent, AssistantMode, ContextMode, HitlResponse, ProviderKind, SafetyMode,
    SessionOverrides, WebSearchBackend,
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
    let rx = stdin_rx?;
    // Drain any buffered keypresses/newlines typed while the agent was streaming so
    // an accidental Enter does not auto-approve a plan or tool call.
    while rx.try_recv().is_ok() {}
    print!("{prompt_str}");
    let _ = io::stdout().flush();
    tokio::select! {
        res = rx.recv() => {
            match res {
                Some(Some(line)) => Some(line),
                _ => {
                    engine.interrupt();
                    None
                }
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
    quiet_stdout: bool,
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
            if !quiet_stdout {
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
            }
            if auto_approve {
                if !quiet_stdout {
                    println!("  {}", pal.green("[auto-approved]"));
                }
                engine.submit_hitl_response(action_id, HitlResponse::approve());
                return;
            }
            if !interactive {
                if !quiet_stdout {
                    println!("  {}", pal.red("[non-interactive: denied]"));
                }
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
            if !quiet_stdout {
                println!();
                println!(
                    "  {} Plan Approval ({complexity}): {reasoning}",
                    pal.yellow("[HITL]")
                );
                for st in subtasks {
                    println!("    ○ [{}] {}: {}", st.id, st.title, st.scope);
                }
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
                Some("") => HitlResponse::approve(),
                Some(s) if matches!(s.to_ascii_lowercase().as_str(), "y" | "yes" | "ok" | "approve") => {
                    HitlResponse::approve()
                }
                Some(s) if matches!(s.to_ascii_lowercase().as_str(), "n" | "no") => {
                    HitlResponse::reject(None)
                }
                Some(fb) => HitlResponse::reject(Some(fb.to_string())),
            };
            engine.submit_hitl_response(action_id, resp);
        }
        AgentEvent::AskUser {
            action_id,
            question,
            options,
            multi_select,
        } => {
            if !quiet_stdout {
                println!();
                println!("  {} {question}", pal.cyan("[question]"));
                if !options.is_empty() {
                    let hint = if *multi_select { " (pick one or more)" } else { "" };
                    println!("  Options{hint}:");
                    for (idx, opt) in options.iter().enumerate() {
                        println!("    {}. {opt}", idx + 1);
                    }
                }
            }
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
                    let resolved = if !options.is_empty() {
                        if let Ok(n) = ans.trim().parse::<usize>()
                            && n >= 1
                            && n <= options.len()
                        {
                            options[n - 1].clone()
                        } else {
                            ans
                        }
                    } else {
                        ans
                    };
                    engine.submit_hitl_response(action_id, HitlResponse::answer(resolved));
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
        Some("") => HitlResponse::reject(None),
        Some(s) if matches!(s.to_ascii_lowercase().as_str(), "n" | "no") => {
            HitlResponse::reject(None)
        }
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
                        if !interrupted {
                            handle_hitl_event(
                                engine,
                                &ev,
                                auto_approve || cfg.safety_mode == SafetyMode::Auto,
                                interactive,
                                json_output,
                                stdin_rx.as_mut(),
                                pal,
                            )
                            .await;
                        }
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

        if input.starts_with('/') && !input.starts_with("/skill ") {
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
                        | AgentEvent::AskUser { .. }
                            if !sent_cancel =>
                        {
                            handle_hitl_event(
                                engine,
                                &ev,
                                cfg.safety_mode == SafetyMode::Auto,
                                true,
                                false,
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
    let trimmed = input.trim();
    let tokens: Vec<&str> = trimmed.split_whitespace().collect();
    let cmd = tokens.first().copied().unwrap_or("");
    let arg1 = tokens.get(1).copied().unwrap_or("");
    let arg2 = tokens.get(2).copied().unwrap_or("");
    // Remainder after `cmd arg1` (preserving spaces for search queries or paths)
    let rest_after_arg1: String = if tokens.len() > 2 {
        tokens[2..].join(" ")
    } else {
        String::new()
    };

    match cmd {
        "/exit" | "/quit" => return true,
        "/help" => {
            println!("Slash commands:");
            println!("  /new | /reset                     Start a fresh session");
            println!("  /light | /deep                    Switch between Light and Deep Assistant mode");
            println!("  /assistant <light|deep>           Switch Assistant mode");
            println!("  /critic <on|off>                  Toggle Critic in Light mode (auto-on in Deep)");
            println!("  /web <on|off|ddg|searxng|gemini>  Toggle web search or switch backend");
            println!("  /skills [list|enable|disable|import <url_or_path>] Manage local skills");
            println!("  /skill <name> [request]           Explicitly invoke a skill in your prompt");
            println!("  /mode <low|normal|high>           Switch context budget");
            println!("  /safety <safe|auto|strict>        Switch HITL safety level");
            println!("  /thinking <on|off>                Toggle reasoning output & kwargs");
            println!("  /model [name]                     Show or switch active model");
            println!("  /provider [name]                  Show or switch active provider");
            println!("  /sessions [load <id>|del <id>]    List, load, or delete saved sessions");
            println!("  /memory [list|search <q>|clear]   Inspect long-term RAG memory");
            println!("  /exit | /quit                     Exit CLI");
        }
        "/new" | "/reset" => {
            let sid = engine.reset_session();
            println!("  {}", pal.green(&format!("Started fresh session: {sid}")));
        }
        "/light" => {
            engine.set_assistant_mode(AssistantMode::Light);
            let _ = engine.update_session_overrides(
                &engine.active_session_id(),
                SessionOverrides {
                    assistant_mode: Some(AssistantMode::Light),
                    ..Default::default()
                },
            );
            let _ = engine.config_snapshot().save_atomic(config_path);
            println!("  Assistant mode -> Light (direct + optional Critic)");
        }
        "/deep" => {
            engine.set_assistant_mode(AssistantMode::Deep);
            let _ = engine.update_session_overrides(
                &engine.active_session_id(),
                SessionOverrides {
                    assistant_mode: Some(AssistantMode::Deep),
                    ..Default::default()
                },
            );
            let _ = engine.config_snapshot().save_atomic(config_path);
            println!("  Assistant mode -> Deep (planning + auto Critic, unbounded retries)");
        }
        "/assistant" => {
            if let Some(m) = AssistantMode::parse_lossy(arg1) {
                engine.set_assistant_mode(m);
                let _ = engine.update_session_overrides(
                    &engine.active_session_id(),
                    SessionOverrides {
                        assistant_mode: Some(m),
                        ..Default::default()
                    },
                );
                let _ = engine.config_snapshot().save_atomic(config_path);
                println!("  Assistant mode -> {}", m.label());
            } else {
                let eff = engine.effective_session_config(&engine.active_session_id());
                println!(
                    "  Usage: /assistant <light|deep> (current: {})",
                    eff.assistant_mode.label()
                );
            }
        }
        "/mode" => {
            if let Some(m) = ContextMode::parse_lossy(arg1) {
                engine.set_context_mode(m);
                let _ = engine.update_session_overrides(
                    &engine.active_session_id(),
                    SessionOverrides {
                        context_mode: Some(m),
                        ..Default::default()
                    },
                );
                let _ = engine.config_snapshot().save_atomic(config_path);
                println!("  Context mode -> {}", m.label());
            } else {
                let eff = engine.effective_session_config(&engine.active_session_id());
                println!(
                    "  Usage: /mode <low|normal|high> (current: {})",
                    eff.context_mode.label()
                );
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
                let _ = engine.update_session_overrides(
                    &engine.active_session_id(),
                    SessionOverrides {
                        critic_enabled: Some(true),
                        ..Default::default()
                    },
                );
                let _ = engine.config_snapshot().save_atomic(config_path);
                println!("  Light-mode Critic -> on (Deep mode is always on)");
            }
            "off" | "false" | "0" => {
                engine.set_critic_enabled(false);
                let _ = engine.update_session_overrides(
                    &engine.active_session_id(),
                    SessionOverrides {
                        critic_enabled: Some(false),
                        ..Default::default()
                    },
                );
                let _ = engine.config_snapshot().save_atomic(config_path);
                println!("  Light-mode Critic -> off (Deep mode is always on)");
            }
            _ => {
                let eff = engine.effective_session_config(&engine.active_session_id());
                println!(
                    "  Usage: /critic <on|off> (current Light setting: {}, Deep is always auto-on)",
                    if eff.agents.critic_enabled { "on" } else { "off" }
                );
            }
        },
        "/web" => {
            let mut cfg = engine.config_snapshot();
            let sid = engine.active_session_id();
            match arg1.to_ascii_lowercase().as_str() {
                "on" | "true" | "1" => {
                    cfg.web.enabled = true;
                    engine.update_config(cfg.clone());
                    let _ = engine.update_session_overrides(
                        &sid,
                        SessionOverrides {
                            web_enabled: Some(true),
                            ..Default::default()
                        },
                    );
                    let _ = cfg.save_atomic(config_path);
                    println!("  Web Search -> on ({})", cfg.web.backend.label());
                }
                "off" | "false" | "0" => {
                    cfg.web.enabled = false;
                    engine.update_config(cfg.clone());
                    let _ = engine.update_session_overrides(
                        &sid,
                        SessionOverrides {
                            web_enabled: Some(false),
                            ..Default::default()
                        },
                    );
                    let _ = cfg.save_atomic(config_path);
                    println!("  Web Search -> off");
                }
                "ddg" | "duckduckgo" => {
                    cfg.web.backend = WebSearchBackend::DuckDuckGo;
                    cfg.web.enabled = true;
                    engine.update_config(cfg.clone());
                    let _ = engine.update_session_overrides(
                        &sid,
                        SessionOverrides {
                            web_enabled: Some(true),
                            ..Default::default()
                        },
                    );
                    let _ = cfg.save_atomic(config_path);
                    println!("  Web Search -> on (DuckDuckGo)");
                }
                "searxng" | "rustxng" => {
                    cfg.web.backend = WebSearchBackend::Searxng;
                    cfg.web.enabled = true;
                    engine.update_config(cfg.clone());
                    let _ = engine.update_session_overrides(
                        &sid,
                        SessionOverrides {
                            web_enabled: Some(true),
                            ..Default::default()
                        },
                    );
                    let _ = cfg.save_atomic(config_path);
                    println!("  Web Search -> on (SearXNG: {})", cfg.web.searxng_url);
                }
                "gemini" | "google" => {
                    cfg.web.backend = WebSearchBackend::GeminiGrounding;
                    cfg.web.enabled = true;
                    engine.update_config(cfg.clone());
                    let _ = engine.update_session_overrides(
                        &sid,
                        SessionOverrides {
                            web_enabled: Some(true),
                            ..Default::default()
                        },
                    );
                    let _ = cfg.save_atomic(config_path);
                    println!("  Web Search -> on (Gemini Google Grounding)");
                }
                _ => {
                    let eff = engine.effective_session_config(&sid);
                    println!(
                        "  Usage: /web <on|off|ddg|searxng|gemini> (current: {} / {})",
                        if eff.web.enabled { "on" } else { "off" },
                        eff.web.backend.label()
                    );
                }
            }
        }
        "/skills" => {
            let sid = engine.active_session_id();
            let eff = engine.effective_session_config(&sid);
            let mut cfg = engine.config_snapshot();
            let ws_roots = eff.resolved_workspace_roots();
            let skills_dir = cfg.resolved_skills_dir();
            match arg1.to_ascii_lowercase().as_str() {
                "" | "list" => {
                    let reg = SkillRegistry::discover(
                        &skills_dir,
                        ws_roots.first().map(|p| p.as_path()),
                        &cfg.skills,
                    );
                    let list = reg.list_summaries();
                    if list.is_empty() {
                        println!("  No skills found.");
                    } else {
                        for s in list {
                            let mark = if s.enabled { pal.green("ON ") } else { pal.dim("OFF") };
                            let script_tag = if s.has_scripts { " [scripts]" } else { "" };
                            println!(
                                "  {mark} {} ({}){} — {}",
                                pal.bold(&s.name),
                                s.source,
                                script_tag,
                                s.description
                            );
                        }
                    }
                }
                "enable" if !arg2.is_empty() => {
                    cfg.skills
                        .disabled_skills
                        .retain(|s| !s.eq_ignore_ascii_case(arg2));
                    engine.update_config(cfg.clone());
                    let _ = cfg.save_atomic(config_path);
                    println!("  Skill '{arg2}' -> enabled");
                }
                "disable" if !arg2.is_empty() => {
                    if !cfg
                        .skills
                        .disabled_skills
                        .iter()
                        .any(|s| s.eq_ignore_ascii_case(arg2))
                    {
                        cfg.skills.disabled_skills.push(arg2.to_string());
                    }
                    engine.update_config(cfg.clone());
                    let _ = cfg.save_atomic(config_path);
                    println!("  Skill '{arg2}' -> disabled");
                }
                "import" if !rest_after_arg1.is_empty() => {
                    let src = rest_after_arg1.trim();
                    let expanded = expand_tilde(Path::new(src));
                    let res = if expanded.is_dir() {
                        import_skills_from_dir(&expanded, &skills_dir)
                    } else {
                        import_from_github(src, &skills_dir).await
                    };
                    match res {
                        Ok(imported) => {
                            let names: Vec<String> =
                                imported.iter().map(|s| s.name.clone()).collect();
                            println!(
                                "  {}",
                                pal.green(&format!(
                                    "Imported {} skill(s): {}",
                                    names.len(),
                                    names.join(", ")
                                ))
                            );
                        }
                        Err(e) => println!("  {}", pal.red(&format!("Import failed: {e}"))),
                    }
                }
                _ => {
                    println!("  Usage: /skills [list | enable <name> | disable <name> | import <github_url_or_dir>]");
                }
            }
        }
        "/model" => {
            let sid = engine.active_session_id();
            let eff = engine.effective_session_config(&sid);
            let mut cfg = engine.config_snapshot();
            let active = eff.active_provider;
            if arg1.is_empty() {
                let model = &eff.provider_settings(active).model;
                println!("  Active model ({}): {model}", active.display_name());
                for m in cfg.saved_models(active, &[]) {
                    println!("    - {m}");
                }
            } else {
                let chosen = cfg.set_provider_model(active, arg1, true);
                engine.update_config(cfg.clone());
                let _ = engine.update_session_overrides(
                    &sid,
                    SessionOverrides {
                        provider: Some(active),
                        model: Some(chosen.clone()),
                        ..Default::default()
                    },
                );
                let _ = cfg.save_atomic(config_path);
                println!("  Model -> {chosen}");
            }
        }
        "/provider" => {
            let sid = engine.active_session_id();
            if arg1.is_empty() {
                let cur = engine.effective_session_config(&sid).active_provider;
                println!("  Active provider: {}", cur.display_name());
                for p in ProviderKind::ALL {
                    println!("    - {} ({})", p.as_str(), p.display_name());
                }
            } else if let Some(kind) = ProviderKind::from_str_lossy(arg1) {
                engine.set_provider(kind);
                let _ = engine.update_session_overrides(
                    &sid,
                    SessionOverrides {
                        provider: Some(kind),
                        ..Default::default()
                    },
                );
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
                let deleted = engine.delete_session_clean(arg2);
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
                .effective_session_config(&engine.active_session_id())
                .resolved_workspace_roots()
                .first()
                .map(|p| p.to_string_lossy().into_owned());
            match arg1 {
                "clear" => {
                    let count = store.clear_memories(ws.as_deref()).unwrap_or(0);
                    println!("  Cleared {count} project memories.");
                }
                "search" => {
                    if rest_after_arg1.is_empty() {
                        println!("  Usage: /memory search <query>");
                    } else {
                        match store
                            .query_memories(&rest_after_arg1, ws.as_deref(), 10, 0.05)
                            .await
                        {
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
