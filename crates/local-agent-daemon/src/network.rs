use serde::Serialize;
use std::process::Command;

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

fn run_tailscale_cmd(args: &[&str]) -> Option<String> {
    let mut cmd = Command::new("tailscale");
    cmd.args(args);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let output = cmd.output().ok()?;
    if !output.status.success() {
        return None;
    }
    String::from_utf8(output.stdout).ok()
}
