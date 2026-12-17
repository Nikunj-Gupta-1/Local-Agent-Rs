use serde::Serialize;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Serialize)]
pub struct NetworkInfo {
    pub hostname: String,
    pub os: String,
    pub tailscale_ip: Option<String>,
    pub tailscale_dns: Option<String>,
}

/// Detect local hostname and Tailscale IPv4 / MagicDNS name cleanly (best-effort, never fails).
pub fn detect_network_info() -> NetworkInfo {
    let hostname = std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(detect_os_hostname)
        .unwrap_or_else(|| "local-agent-host".to_string());

    let tailscale_ip = run_tailscale_cmd(&["ip", "-4"])
        .and_then(|out| out.lines().next().map(|l| l.trim().to_string()))
        .filter(|s| !s.is_empty() && s.contains('.'));

    let tailscale_dns = detect_tailscale_dns();

    NetworkInfo {
        hostname,
        os: std::env::consts::OS.to_string(),
        tailscale_ip,
        tailscale_dns,
    }
}

fn detect_tailscale_dns() -> Option<String> {
    let raw = run_tailscale_cmd(&["status", "--json"])?;
    let val: serde_json::Value = serde_json::from_str(&raw).ok()?;
    val.pointer("/Self/DNSName")
        .and_then(|v| v.as_str())
        .map(|s| s.trim_end_matches('.').to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            val.pointer("/Self/HostName")
                .and_then(|v| v.as_str())
                .map(str::to_string)
                .filter(|s| !s.is_empty())
        })
}

#[cfg(target_os = "macos")]
fn detect_os_hostname() -> Option<String> {
    for (bin, args) in [("scutil", &["--get", "LocalHostName"][..]), ("hostname", &["-s"][..])] {
        if let Ok(out) = Command::new(bin).args(args).output()
            && out.status.success()
            && let Ok(text) = String::from_utf8(out.stdout)
        {
            let trimmed = text.trim().to_string();
            if !trimmed.is_empty() {
                return Some(trimmed);
            }
        }
    }
    None
}

#[cfg(not(target_os = "macos"))]
fn detect_os_hostname() -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        if let Ok(text) = std::fs::read_to_string("/etc/hostname") {
            let trimmed = text.trim().to_string();
            if !trimmed.is_empty() {
                return Some(trimmed);
            }
        }
    }
    None
}

fn run_tailscale_cmd(args: &[&str]) -> Option<String> {
    #[cfg(target_os = "macos")]
    let candidates = [
        "tailscale",
        "/usr/local/bin/tailscale",
        "/opt/homebrew/bin/tailscale",
        "/Applications/Tailscale.app/Contents/MacOS/Tailscale",
    ];
    #[cfg(windows)]
    let candidates = [
        "tailscale",
        r"C:\Program Files\Tailscale\tailscale.exe",
        r"C:\Program Files (x86)\Tailscale\tailscale.exe",
    ];
    #[cfg(all(not(target_os = "macos"), not(windows)))]
    let candidates = ["tailscale", "/usr/bin/tailscale", "/usr/local/bin/tailscale"];

    for bin in candidates {
        let mut cmd = Command::new(bin);
        cmd.args(args)
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        let Ok(mut child) = cmd.spawn() else {
            continue;
        };
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            match child.try_wait() {
                Ok(Some(status)) => {
                    if status.success()
                        && let Ok(out) = child.wait_with_output()
                        && let Ok(text) = String::from_utf8(out.stdout)
                    {
                        return Some(text);
                    }
                    break;
                }
                Ok(None) => {
                    if Instant::now() >= deadline {
                        let _ = child.kill();
                        let _ = child.wait();
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(25));
                }
                Err(_) => break,
            }
        }
    }
    None
}
