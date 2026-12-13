use serde_json::{json, Value};
use std::path::Path;
use std::process::Stdio;
use std::time::{Duration, Instant};
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

pub fn check_blocked<'a>(cmd: &str, blocked: &'a [String]) -> Option<&'a str> {
    for pattern in blocked {
        if !pattern.is_empty() && cmd.contains(pattern.as_str()) {
            return Some(pattern.as_str());
        }
    }
    None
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

    let child = match command.spawn() {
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
                        "cwd": cwd.to_string_lossy(),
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
        let blocked = vec!["rm -rf".to_string()];

        let hit = run_command("rm -rf /tmp/foo", td.path(), &blocked, 5, 1000, CancellationToken::new()).await;
        assert_eq!(hit["ok"], false);
        assert_eq!(hit["blocked"], true);

        let pwd = run_command("pwd", td.path(), &blocked, 5, 1000, CancellationToken::new()).await;
        assert_eq!(pwd["ok"], true);
        assert_eq!(pwd["exit_code"], 0);
        let canon_td = std::fs::canonicalize(td.path()).unwrap();
        assert_eq!(pwd["stdout"].as_str().unwrap().trim(), canon_td.to_string_lossy());

        // Instant cancellation test
        let cancel = CancellationToken::new();
        let cancel_clone = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(60)).await;
            cancel_clone.cancel();
        });
        let start = Instant::now();
        let cancelled = run_command("sleep 10", td.path(), &blocked, 30, 1000, cancel).await;
        assert_eq!(cancelled["cancelled"], true);
        assert!(start.elapsed() < Duration::from_secs(1));
    }
}
