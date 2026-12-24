use local_agent_core::config::AppConfig;
use local_agent_core::types::{
    AgentEvent, AssistantMode, DiffPreview, SubtaskStatus, UsageMetrics,
};
use serde_json::Value;
use std::io::{IsTerminal, Write};
use std::process::Command;

#[derive(Debug, Clone, Copy)]
pub struct AnsiPalette {
    pub color: bool,
}

impl AnsiPalette {
    pub fn detect() -> Self {
        let no_color = std::env::var_os("NO_COLOR").is_some();
        let is_tty = std::io::stdout().is_terminal();
        Self {
            color: is_tty && !no_color,
        }
    }

    fn wrap(&self, code: &str, text: &str) -> String {
        if self.color {
            format!("\x1b[{code}m{text}\x1b[0m")
        } else {
            text.to_string()
        }
    }

    pub fn bold(&self, t: &str) -> String {
        self.wrap("1", t)
    }

    pub fn dim(&self, t: &str) -> String {
        self.wrap("2", t)
    }

    pub fn cyan(&self, t: &str) -> String {
        self.wrap("36", t)
    }

    pub fn green(&self, t: &str) -> String {
        self.wrap("32", t)
    }

    pub fn red(&self, t: &str) -> String {
        self.wrap("31", t)
    }

    pub fn yellow(&self, t: &str) -> String {
        self.wrap("33", t)
    }

    pub fn magenta(&self, t: &str) -> String {
        self.wrap("35", t)
    }
}

pub fn print_banner(cfg: &AppConfig, session_id: &str, pal: AnsiPalette) {
    let prov = cfg.active_provider;
    let model = &cfg.provider_settings(prov).model;
    let ws = cfg
        .resolved_workspace_roots()
        .first()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| ".".to_string());

    println!(
        "{}",
        pal.bold(&format!("Local-Agent-Rs v{}", env!("CARGO_PKG_VERSION")))
    );
    println!(
        "  {} {}  |  {} {}  |  {} {}",
        pal.dim("Provider:"),
        pal.cyan(prov.display_name()),
        pal.dim("Model:"),
        pal.bold(model),
        pal.dim("Session:"),
        pal.dim(session_id)
    );
    let critic_label = match cfg.assistant_mode {
        AssistantMode::Deep => "AUTO (∞)",
        AssistantMode::Light => {
            if cfg.agents.critic_enabled {
                "on"
            } else {
                "off"
            }
        }
    };
    let web_label = if cfg.web.enabled {
        format!("on ({})", cfg.web.backend.label())
    } else {
        "off".to_string()
    };
    println!(
        "  {} {}  |  {} {}  |  {} {}  |  {} {}  |  {} {}",
        pal.dim("Assistant:"),
        pal.bold(cfg.assistant_mode.label()),
        pal.dim("Context:"),
        cfg.context_mode.label(),
        pal.dim("Safety:"),
        cfg.safety_mode.as_str(),
        pal.dim("Critic:"),
        critic_label,
        pal.dim("Web:"),
        web_label
    );
    println!("  {} {}", pal.dim("Workspace:"), ws);
    println!("  {}", pal.dim("Type /help for commands, Ctrl+C to cancel a running turn."));
    println!();
}

pub fn print_diff_preview(diff: &DiffPreview, pal: AnsiPalette) {
    let label = if diff.is_new_file {
        format!("Diff Preview (new file: {})", diff.path)
    } else {
        format!("Diff Preview ({} @ line {})", diff.path, diff.start_line)
    };
    println!("  {}", pal.cyan(&label));
    for line in &diff.context_before {
        println!("    {}", pal.dim(&format!("  {line}")));
    }
    for line in &diff.removed_lines {
        println!("    {}", pal.red(&format!("- {line}")));
    }
    for line in &diff.added_lines {
        println!("    {}", pal.green(&format!("+ {line}")));
    }
    for line in &diff.context_after {
        println!("    {}", pal.dim(&format!("  {line}")));
    }
    if diff.truncated {
        println!("    {}", pal.dim("... [diff preview truncated]"));
    }
}

pub fn format_usage_metrics(m: &UsageMetrics) -> String {
    let pct = if m.context_window > 0 {
        (m.estimated_input_tokens as f64 / m.context_window as f64) * 100.0
    } else {
        0.0
    };
    let ttft = m
        .ttft_ms
        .map(|ms| format!(" | ttft {ms}ms"))
        .unwrap_or_default();
    let tps = m
        .tok_per_sec
        .map(|v| format!(" | {v:.1} tok/s"))
        .unwrap_or_default();
    format!(
        "[ctx {}/{} ({pct:.1}%){ttft}{tps}]",
        m.estimated_input_tokens, m.context_window
    )
}

pub fn send_desktop_notification(title: &str, message: &str) {
    let clean_title = title.trim();
    let clean_msg = message.trim();
    if clean_msg.is_empty() {
        return;
    }

    #[cfg(target_os = "macos")]
    {
        if let Ok(mut child) = Command::new("terminal-notifier")
            .args(["-title", clean_title, "-message", clean_msg])
            .spawn()
        {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
            return;
        }

        let esc = |s: &str| s.replace('\\', "\\\\").replace('"', "\\\"");
        let script = format!(
            "display notification \"{}\" with title \"{}\"",
            esc(clean_msg),
            esc(clean_title)
        );
        if let Ok(mut child) = Command::new("osascript").args(["-e", &script]).spawn() {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        }
    }

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        use std::process::Stdio;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const TOAST_SCRIPT: &str = r#"
try {
    [Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType = WindowsRuntime] | Out-Null
    [Windows.Data.Xml.Dom.XmlDocument, Windows.Data.Xml.Dom.XmlDocument, ContentType = WindowsRuntime] | Out-Null
    $t = [System.Security.SecurityElement]::Escape($env:LOCAL_AGENT_NOTIFY_TITLE)
    $m = [System.Security.SecurityElement]::Escape($env:LOCAL_AGENT_NOTIFY_MESSAGE)
    $xml = New-Object Windows.Data.Xml.Dom.XmlDocument
    $xml.LoadXml("<toast><visual><binding template='ToastText02'><text id='1'>$t</text><text id='2'>$m</text></binding></visual></toast>")
    $toast = [Windows.UI.Notifications.ToastNotification]::new($xml)
    $appId = '{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\WindowsPowerShell\v1.0\powershell.exe'
    [Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier($appId).Show($toast)
} catch {}
"#;
        if let Ok(mut child) = Command::new("powershell.exe")
            .args([
                "-NoLogo",
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                TOAST_SCRIPT,
            ])
            .env("LOCAL_AGENT_NOTIFY_TITLE", clean_title)
            .env("LOCAL_AGENT_NOTIFY_MESSAGE", clean_msg)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
        {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        }
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if let Ok(mut child) = Command::new("notify-send")
            .args([clean_title, clean_msg])
            .spawn()
        {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        }
    }
}

/// Stateful stream renderer for terminal output (handles clean newlines across thinking/tokens/tools).
#[derive(Default)]
pub struct StreamRenderer {
    pub in_thinking: bool,
    pub in_tokens: bool,
    pub show_thinking: bool,
    pub latest_metrics: Option<UsageMetrics>,
}

impl StreamRenderer {
    pub fn new(show_thinking: bool) -> Self {
        Self {
            in_thinking: false,
            in_tokens: false,
            show_thinking,
            latest_metrics: None,
        }
    }

    pub fn close_open_streams(&mut self) {
        if self.in_thinking || self.in_tokens {
            println!();
            let _ = std::io::stdout().flush();
            self.in_thinking = false;
            self.in_tokens = false;
        }
    }

    pub fn render(&mut self, event: &AgentEvent, pal: AnsiPalette) {
        match event {
            AgentEvent::MemoryRecalled { items } if !items.is_empty() => {
                self.close_open_streams();
                println!(
                    "{}",
                    pal.dim(&format!("  [memory] Recalled {} context item(s)", items.len()))
                );
            }
            AgentEvent::RouteSelected { route, reason } => {
                self.close_open_streams();
                println!(
                    "{}",
                    pal.dim(&format!("  [route] {route:?}: {reason}"))
                );
            }
            AgentEvent::Status { message } => {
                self.close_open_streams();
                println!("{}", pal.dim(&format!("  [status] {message}")));
            }
            AgentEvent::UsageMetrics { metrics } => {
                self.latest_metrics = Some(metrics.clone());
            }
            AgentEvent::PlannerStart => {
                self.close_open_streams();
                println!("{}", pal.cyan("  [planner] Designing task DAG..."));
            }
            AgentEvent::PlanCreated {
                complexity,
                reasoning,
                subtasks,
            } => {
                self.close_open_streams();
                println!(
                    "  {} ({complexity}): {reasoning}",
                    pal.bold("[plan]")
                );
                for st in subtasks {
                    let badge = match st.status {
                        SubtaskStatus::Pending => "○",
                        SubtaskStatus::Running => "◐",
                        SubtaskStatus::Done => "✓",
                        SubtaskStatus::Failed => "✗",
                    };
                    println!("    {badge} [{}] {}", st.id, st.title);
                }
            }
            AgentEvent::PlanUpdated { reason, subtasks } => {
                self.close_open_streams();
                println!("  {} {reason}", pal.yellow("[replan]"));
                for st in subtasks {
                    let badge = match st.status {
                        SubtaskStatus::Pending => "○",
                        SubtaskStatus::Running => "◐",
                        SubtaskStatus::Done => "✓",
                        SubtaskStatus::Failed => "✗",
                    };
                    println!("    {badge} [{}] {}", st.id, st.title);
                }
            }
            AgentEvent::SubtaskStart { subtask } => {
                self.close_open_streams();
                println!(
                    "\n  {} [{}] {}",
                    pal.bold("[subtask]"),
                    subtask.id,
                    pal.cyan(&subtask.title)
                );
            }
            AgentEvent::Thinking { content } => {
                if !self.show_thinking {
                    return;
                }
                if self.in_tokens {
                    println!();
                    self.in_tokens = false;
                }
                if !self.in_thinking {
                    print!("{}", pal.dim("[thinking] "));
                    self.in_thinking = true;
                }
                print!("{}", pal.dim(content));
                let _ = std::io::stdout().flush();
            }
            AgentEvent::Token { content } => {
                if self.in_thinking {
                    println!();
                    self.in_thinking = false;
                }
                self.in_tokens = true;
                print!("{content}");
                let _ = std::io::stdout().flush();
            }
            AgentEvent::ToolExecuting { name, args } => {
                self.close_open_streams();
                println!(
                    "  {} {} {}",
                    pal.magenta("[tool]"),
                    pal.bold(name),
                    pal.dim(&compact_args(args))
                );
            }
            AgentEvent::ToolResult { name, ok, result } => {
                self.close_open_streams();
                let status = if *ok {
                    pal.green("ok")
                } else {
                    pal.red("err")
                };
                println!(
                    "  {} {} -> {} {}",
                    pal.dim("[result]"),
                    name,
                    status,
                    pal.dim(&summarize_result(result))
                );
            }
            AgentEvent::SubtaskEvaluated {
                subtask_id,
                attempt,
                satisfied,
                reason,
                ..
            } => {
                self.close_open_streams();
                let verdict = if *satisfied {
                    pal.green("SATISFIED")
                } else {
                    pal.yellow("RETRY/REPLAN")
                };
                let target_label = if *subtask_id == 0 {
                    "direct".to_string()
                } else {
                    subtask_id.to_string()
                };
                println!(
                    "  {} [{}] attempt {attempt}: {verdict} — {reason}",
                    pal.bold("[critic]"),
                    target_label
                );
            }
            AgentEvent::ContextCompacted {
                rolling_summary_chars,
                masked_observations,
            } => {
                self.close_open_streams();
                println!(
                    "{}",
                    pal.dim(&format!(
                        "  [memory] Rolling summary updated ({rolling_summary_chars} chars, {masked_observations} masked observation(s))"
                    ))
                );
            }
            AgentEvent::SkillLoaded { name, source } => {
                self.close_open_streams();
                println!(
                    "  {} Loaded skill '{}' ({source})",
                    pal.cyan("[skill]"),
                    pal.bold(name)
                );
            }
            AgentEvent::CapabilitiesRouted {
                phase,
                active_skills,
                injected_skills,
                active_tool_groups,
                reasoning,
                ..
            } => {
                self.close_open_streams();
                let groups: Vec<&str> = active_tool_groups.iter().map(|g| g.as_str()).collect();
                println!(
                    "  {} ({phase}) skills={} injected={} tools={} — {reasoning}",
                    pal.cyan("[router]"),
                    active_skills.join(","),
                    injected_skills.join(","),
                    groups.join(",")
                );
            }
            AgentEvent::ToolApprovalRequired { .. }
            | AgentEvent::PlanApprovalRequired { .. }
            | AgentEvent::AskUser { .. } => {
                self.close_open_streams();
            }
            AgentEvent::ArtifactUpdated { artifact } => {
                self.close_open_streams();
                println!(
                    "  {} {} (v{}, id={})",
                    pal.cyan("[artifact]"),
                    artifact.title,
                    artifact.version,
                    artifact.id
                );
            }
            AgentEvent::UserSteered { message, .. } => {
                self.close_open_streams();
                println!("  {} {message}", pal.cyan("[steer]"));
            }
            AgentEvent::UserNotification { title, message } => {
                self.close_open_streams();
                println!("  {} {title}: {message}", pal.cyan("[notify]"));
                send_desktop_notification(title, message);
            }
            AgentEvent::Interrupted { message } => {
                self.close_open_streams();
                println!("{}", pal.yellow(&format!("  [interrupted] {message}")));
            }
            AgentEvent::Error { error } => {
                self.close_open_streams();
                eprintln!("{}", pal.red(&format!("  [error] {error}")));
            }
            AgentEvent::Complete { .. } => {
                self.close_open_streams();
                if let Some(ref m) = self.latest_metrics {
                    println!("{}", pal.dim(&format!("  {}", format_usage_metrics(m))));
                }
            }
            _ => {}
        }
    }
}

fn compact_args(args: &Value) -> String {
    let s = serde_json::to_string(args).unwrap_or_default();
    if s.chars().count() > 140 {
        format!("{}…", s.chars().take(139).collect::<String>())
    } else {
        s
    }
}

fn summarize_result(res: &Value) -> String {
    if let Some(err) = res.get("error").and_then(Value::as_str) {
        return format!("error: {err}");
    }
    if let Some(path) = res.get("path").and_then(Value::as_str) {
        if let Some(count) = res.get("total_matches").and_then(Value::as_u64) {
            return format!("{path} ({count} matches)");
        }
        return path.to_string();
    }
    compact_args(res)
}
