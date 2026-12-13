use crate::tools::guard::strip_windows_verbatim;
use serde_json::{json, Value};
use std::path::Path;
use std::process::Stdio;
use std::time::{Duration, Instant};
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

#[cfg(windows)]
fn spawn_shell_command(cmd: &str, cwd: &Path) -> std::io::Result<tokio::process::Child> {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let clean_cwd = strip_windows_verbatim(cwd.to_path_buf());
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
fn spawn_shell_command(cmd: &str, cwd: &Path) -> std::io::Result<tokio::process::Child> {
    let shell = if Path::new("/bin/zsh").exists() {
        "/bin/zsh"
    } else {
        "/bin/sh"
    };

    let mut command = Command::new(shell);
    command
        .arg("-c")
        .arg(cmd)
        .current_dir(cwd)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    command.spawn()
}

/// Execute a shell command safely in `cwd` (always workspace root!) with blocked-pattern checks,
/// `kill_on_drop(true)`, timeout enforcement, and instant `CancellationToken` abort.
pub async fn run_command(
    cmd: &str,
    cwd: &Path,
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
    let child = match spawn_shell_command(cmd, &clean_cwd) {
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

    let output_fut = child.wait_with_output();
    let timeout_dur = Duration::from_secs(timeout_secs.max(1));

    tokio::select! {
        _ = cancel.cancelled() => {
            json!({
                "ok": false,
                "cancelled": true,
                "cmd": cmd,
                "error": "Command aborted by user interrupt.",
                "exit_code": -1,
                "duration_ms": start.elapsed().as_millis() as u64,
            })
        }
        res = tokio::time::timeout(timeout_dur, output_fut) => {
            let duration_ms = start.elapsed().as_millis() as u64;
            match res {
                Ok(Ok(output)) => {
                    let full_stdout = String::from_utf8_lossy(&output.stdout);
                    let full_stderr = String::from_utf8_lossy(&output.stderr);
                    let stdout_truncated = full_stdout.chars().count() > max_output_chars;
                    let stdout: String = full_stdout.chars().take(max_output_chars).collect();
                    let stderr: String = full_stderr.chars().take(max_output_chars).collect();
                    let exit_code = output.status.code().unwrap_or(-1);

                    json!({
                        "ok": true,
                        "cmd": cmd,
                        "cwd": clean_cwd.to_string_lossy(),
                        "stdout": stdout,
                        "stderr": stderr,
                        "exit_code": exit_code,
                        "duration_ms": duration_ms,
                        "truncated": stdout_truncated,
                    })
                }
                Ok(Err(err)) => json!({
                    "ok": false,
                    "cmd": cmd,
                    "error": err.to_string(),
                    "exit_code": -1,
                    "duration_ms": duration_ms,
                }),
                Err(_) => json!({
                    "ok": false,
                    "cmd": cmd,
                    "error": format!("Command timed out after {timeout_secs}s"),
                    "exit_code": -1,
                    "duration_ms": duration_ms,
                }),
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
