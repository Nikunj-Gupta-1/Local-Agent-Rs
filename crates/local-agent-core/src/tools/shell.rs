use crate::tools::guard::strip_windows_verbatim;
use serde_json::{json, Value};
use std::path::Path;
use std::process::Stdio;
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

pub fn check_blocked<'a>(cmd: &str, blocked: &'a [String]) -> Option<&'a str> {
    let cmd_lower = cmd.to_ascii_lowercase();
    for pattern in blocked {
        if !pattern.is_empty() && cmd_lower.contains(&pattern.to_ascii_lowercase()) {
            return Some(pattern.as_str());
        }
    }
    None
}

/// Convert a Windows path like `C:\Users\NIKUN\Desktop` into `/mnt/c/Users/NIKUN/Desktop` for WSL2.
pub fn windows_to_wsl_path(path: &Path) -> String {
    let clean = strip_windows_verbatim(path.to_path_buf());
    let raw = clean.to_string_lossy().replace('\\', "/");
    let bytes = raw.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        let drive = (bytes[0] as char).to_ascii_lowercase();
        let rest = raw[2..].trim_start_matches('/');
        if rest.is_empty() {
            format!("/mnt/{drive}")
        } else {
            format!("/mnt/{drive}/{rest}")
        }
    } else {
        raw
    }
}

#[cfg(windows)]
pub(crate) fn spawn_shell_command_with_kind(
    cmd: &str,
    cwd: &Path,
    shell_kind: Option<&str>,
) -> std::io::Result<tokio::process::Child> {
    spawn_shell_command_io(cmd, cwd, shell_kind, false)
}

#[cfg(windows)]
pub(crate) fn spawn_shell_command_interactive(
    cmd: &str,
    cwd: &Path,
    shell_kind: Option<&str>,
) -> std::io::Result<tokio::process::Child> {
    spawn_shell_command_io(cmd, cwd, shell_kind, true)
}

#[cfg(windows)]
fn spawn_shell_command_io(
    cmd: &str,
    cwd: &Path,
    shell_kind: Option<&str>,
    pipe_stdin: bool,
) -> std::io::Result<tokio::process::Child> {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let clean_cwd = strip_windows_verbatim(cwd.to_path_buf());
    let kind = shell_kind
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_else(|| "powershell".to_string());
    let stdin_cfg = || if pipe_stdin { Stdio::piped() } else { Stdio::null() };

    if kind == "cmd" || kind == "cmd.exe" {
        let mut c = Command::new("cmd.exe");
        c.args(["/C", cmd])
            .current_dir(&clean_cwd)
            .stdin(stdin_cfg())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .creation_flags(CREATE_NO_WINDOW)
            .kill_on_drop(true);
        return c.spawn();
    }

    if kind == "wsl" || kind == "bash" {
        let wsl_cwd = windows_to_wsl_path(&clean_cwd);
        let escaped_cwd = wsl_cwd.replace('\'', "'\\''");
        let full = format!("cd '{escaped_cwd}' && {cmd}");
        let mut w = Command::new("wsl.exe");
        w.args(["-d", "Ubuntu", "--", "bash", "-lc", &full])
            .stdin(stdin_cfg())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .creation_flags(CREATE_NO_WINDOW)
            .kill_on_drop(true);
        return w.spawn();
    }

    let ps_script = format!(
        "try {{ [Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false) }} catch {{}}\n\
         $OutputEncoding = [System.Text.UTF8Encoding]::new($false)\n\
         {cmd}"
    );

    let mut ps = Command::new("powershell.exe");
    ps.args([
        "-NoLogo",
        "-NoProfile",
        "-NonInteractive",
        "-ExecutionPolicy",
        "Bypass",
        "-Command",
        &ps_script,
    ])
    .current_dir(&clean_cwd)
    .stdin(stdin_cfg())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .creation_flags(CREATE_NO_WINDOW)
    .kill_on_drop(true);

    match ps.spawn() {
        Ok(child) => Ok(child),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            let mut fallback = Command::new("cmd.exe");
            fallback
                .args(["/C", cmd])
                .current_dir(&clean_cwd)
                .stdin(stdin_cfg())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .creation_flags(CREATE_NO_WINDOW)
                .kill_on_drop(true);
            fallback.spawn()
        }
        Err(err) => Err(err),
    }
}

#[cfg(not(windows))]
pub(crate) fn spawn_shell_command_with_kind(
    cmd: &str,
    cwd: &Path,
    shell_kind: Option<&str>,
) -> std::io::Result<tokio::process::Child> {
    spawn_shell_command_io(cmd, cwd, shell_kind, false)
}

#[cfg(not(windows))]
pub(crate) fn spawn_shell_command_interactive(
    cmd: &str,
    cwd: &Path,
    shell_kind: Option<&str>,
) -> std::io::Result<tokio::process::Child> {
    spawn_shell_command_io(cmd, cwd, shell_kind, true)
}

#[cfg(not(windows))]
fn spawn_shell_command_io(
    cmd: &str,
    cwd: &Path,
    shell_kind: Option<&str>,
    pipe_stdin: bool,
) -> std::io::Result<tokio::process::Child> {
    let shell = match shell_kind.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
        Some("bash") => "/bin/bash",
        Some("sh") => "/bin/sh",
        _ if Path::new("/bin/zsh").exists() => "/bin/zsh",
        _ => "/bin/sh",
    };

    let mut command = Command::new(shell);
    command
        .arg("-c")
        .arg(cmd)
        .current_dir(cwd)
        .stdin(if pipe_stdin { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .kill_on_drop(true);
    command.spawn()
}

pub(crate) fn kill_process_tree(pid: Option<u32>) {
    let Some(pid) = pid else {
        return;
    };
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let _ = std::process::Command::new("taskkill")
            .args(["/F", "/T", "/PID", &pid.to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .status();
    }
    #[cfg(not(windows))]
    {
        let _ = std::process::Command::new("kill")
            .args(["-9", &format!("-{pid}")])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

async fn read_stream_capped<R: AsyncRead + Unpin>(
    reader: Option<R>,
    max_bytes: usize,
) -> (Vec<u8>, bool) {
    let Some(mut r) = reader else {
        return (Vec::new(), false);
    };
    let mut out = Vec::with_capacity(max_bytes.min(16_384));
    let mut buf = [0u8; 4096];
    let mut truncated = false;
    loop {
        match r.read(&mut buf).await {
            Ok(0) => break,
            Ok(n) => {
                if out.len() < max_bytes {
                    let take = n.min(max_bytes - out.len());
                    out.extend_from_slice(&buf[..take]);
                    if take < n {
                        truncated = true;
                    }
                } else {
                    truncated = true;
                }
            }
            Err(_) => break,
        }
    }
    (out, truncated)
}

/// Execute a shell command safely in `cwd` (always workspace root!) with blocked-pattern checks,
/// process-tree cleanup on timeout/cancel, capped stdout/stderr RAM, and instant `CancellationToken` abort.
pub async fn run_command(
    cmd: &str,
    cwd: &Path,
    blocked: &[String],
    timeout_secs: u64,
    max_output_chars: usize,
    cancel: CancellationToken,
) -> Value {
    run_command_with_shell(cmd, cwd, None, blocked, timeout_secs, max_output_chars, cancel).await
}

/// Execute a shell command safely in `cwd` with optional shell selector (`powershell`, `cmd`, `wsl`),
/// blocked-pattern checks, process-tree cleanup on timeout/cancel, and capped stdout/stderr.
pub async fn run_command_with_shell(
    cmd: &str,
    cwd: &Path,
    shell_kind: Option<&str>,
    blocked: &[String],
    timeout_secs: u64,
    max_output_chars: usize,
    cancel: CancellationToken,
) -> Value {
    if let Some(hit) = check_blocked(cmd, blocked) {
        return json!({
            "ok": false,
            "blocked": true,
            "reason": format!("Command contains blocked pattern: '{hit}'"),
            "cmd": cmd,
        });
    }

    let start = Instant::now();
    let clean_cwd = strip_windows_verbatim(cwd.to_path_buf());
    let mut child = match spawn_shell_command_with_kind(cmd, &clean_cwd, shell_kind) {
        Ok(c) => c,
        Err(err) => {
            return json!({
                "ok": false,
                "cmd": cmd,
                "error": err.to_string(),
                "exit_code": -1,
                "duration_ms": 0,
            });
        }
    };

    let pid = child.id();
    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let byte_cap = max_output_chars.saturating_mul(4).saturating_add(65_536).min(2 * 1024 * 1024);

    let wait_all = async {
        let (status_res, (out_bytes, out_cap), (err_bytes, err_cap)) = tokio::join!(
            child.wait(),
            read_stream_capped(stdout_pipe, byte_cap),
            read_stream_capped(stderr_pipe, byte_cap),
        );
        (status_res, out_bytes, out_cap, err_bytes, err_cap)
    };
    let timeout_dur = Duration::from_secs(timeout_secs.max(1));

    tokio::select! {
        biased;
        _ = cancel.cancelled() => {
            kill_process_tree(pid);
            json!({
                "ok": false,
                "cancelled": true,
                "cmd": cmd,
                "error": "Command aborted by user interrupt.",
                "exit_code": -1,
                "duration_ms": start.elapsed().as_millis() as u64,
            })
        }
        res = tokio::time::timeout(timeout_dur, wait_all) => {
            let duration_ms = start.elapsed().as_millis() as u64;
            match res {
                Ok((Ok(status), out_bytes, out_cap, err_bytes, err_cap)) => {
                    let full_stdout = String::from_utf8_lossy(&out_bytes);
                    let full_stderr = String::from_utf8_lossy(&err_bytes);
                    let stdout_truncated = out_cap || full_stdout.chars().count() > max_output_chars;
                    let stdout: String = full_stdout.chars().take(max_output_chars).collect();
                    let stderr: String = full_stderr.chars().take(max_output_chars).collect();
                    let exit_code = status.code().unwrap_or(-1);

                    json!({
                        "ok": true,
                        "cmd": cmd,
                        "cwd": clean_cwd.to_string_lossy(),
                        "stdout": stdout,
                        "stderr": stderr,
                        "exit_code": exit_code,
                        "duration_ms": duration_ms,
                        "truncated": stdout_truncated || err_cap,
                    })
                }
                Ok((Err(err), ..)) => {
                    kill_process_tree(pid);
                    json!({
                        "ok": false,
                        "cmd": cmd,
                        "error": err.to_string(),
                        "exit_code": -1,
                        "duration_ms": duration_ms,
                    })
                }
                Err(_) => {
                    kill_process_tree(pid);
                    json!({
                        "ok": false,
                        "cmd": cmd,
                        "error": format!("Command timed out after {timeout_secs}s"),
                        "exit_code": -1,
                        "duration_ms": duration_ms,
                    })
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn runs_in_workspace_cwd_blocks_patterns_and_cancels_instantly() {
        let td = tempfile::tempdir().unwrap();
        let blocked = vec![
            "rm -rf".to_string(),
            "Remove-Item -Recurse -Force".to_string(),
        ];

        let hit = run_command("rm -rf /tmp/foo", td.path(), &blocked, 5, 1000, CancellationToken::new()).await;
        assert_eq!(hit["ok"], false);
        assert_eq!(hit["blocked"], true);

        let hit_ci = run_command(
            "remove-item -recurse -force C:\\temp",
            td.path(),
            &blocked,
            5,
            1000,
            CancellationToken::new(),
        )
        .await;
        assert_eq!(hit_ci["ok"], false);
        assert_eq!(hit_ci["blocked"], true);

        #[cfg(windows)]
        let pwd_cmd = "(Get-Location).Path";
        #[cfg(not(windows))]
        let pwd_cmd = "pwd";

        let pwd = run_command(pwd_cmd, td.path(), &blocked, 10, 1000, CancellationToken::new()).await;
        assert_eq!(pwd["ok"], true);
        assert_eq!(pwd["exit_code"], 0);
        let canon_td = strip_windows_verbatim(std::fs::canonicalize(td.path()).unwrap());
        assert_eq!(
            pwd["stdout"].as_str().unwrap().trim().to_ascii_lowercase(),
            canon_td.to_string_lossy().to_ascii_lowercase()
        );

        #[cfg(windows)]
        {
            let utf8_res = run_command(
                "Write-Output 'UTF-8 clean — OK'",
                td.path(),
                &blocked,
                10,
                1000,
                CancellationToken::new(),
            )
            .await;
            assert_eq!(utf8_res["ok"], true);
            assert!(
                utf8_res["stdout"].as_str().unwrap().contains('—'),
                "Windows PowerShell stdout must preserve UTF-8 em-dash, got: {:?}",
                utf8_res["stdout"]
            );
        }

        // Instant cancellation test
        let cancel = CancellationToken::new();
        let cancel_clone = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(60)).await;
            cancel_clone.cancel();
        });
        let start = Instant::now();
        #[cfg(windows)]
        let sleep_cmd = "Start-Sleep -Seconds 10";
        #[cfg(not(windows))]
        let sleep_cmd = "sleep 10";

        let cancelled = run_command(sleep_cmd, td.path(), &blocked, 30, 1000, cancel).await;
        assert_eq!(cancelled["cancelled"], true);
        assert!(start.elapsed() < Duration::from_secs(2));
    }
}
