use crate::skills::SkillRegistry;
use crate::tools::guard::{guard_path, strip_windows_verbatim};
use crate::tools::shell::kill_process_tree;
#[cfg(windows)]
use crate::tools::shell::windows_to_wsl_path;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

async fn read_capped<R: AsyncRead + Unpin>(reader: Option<R>, max_bytes: usize) -> (Vec<u8>, bool) {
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

/// Resolve and confine `script_rel` strictly inside `<skill_dir>/scripts/`.
pub fn resolve_skill_script_path(skill_dir: &Path, script_rel: &str) -> Result<PathBuf, String> {
    let scripts_root = skill_dir.join("scripts");
    if !scripts_root.is_dir() {
        return Err("This skill does not contain a `scripts/` directory.".to_string());
    }
    let trimmed = script_rel.trim().replace('\\', "/");
    if trimmed.is_empty() {
        return Err("`script` parameter cannot be empty.".to_string());
    }
    let rel = trimmed.strip_prefix("scripts/").unwrap_or(&trimmed);
    if rel.starts_with('/') || rel.contains("..") {
        return Err(format!(
            "Invalid script path '{script_rel}': must stay inside the skill's scripts/ directory."
        ));
    }
    let candidate = scripts_root.join(rel);
    if !candidate.is_file() {
        return Err(format!(
            "Script '{script_rel}' not found inside '{}'.",
            scripts_root.to_string_lossy()
        ));
    }
    let canon_root = std::fs::canonicalize(&scripts_root)
        .map_err(|e| format!("Failed to resolve scripts dir: {e}"))?;
    let canon_file = std::fs::canonicalize(&candidate)
        .map_err(|e| format!("Failed to resolve script path: {e}"))?;
    if !canon_file.starts_with(&canon_root) {
        return Err("Script path escapes the skill's scripts/ directory.".to_string());
    }
    Ok(strip_windows_verbatim(canon_file))
}

#[cfg(windows)]
fn spawn_script_for_ext(
    script_path: &Path,
    skill_dir: &Path,
    args: &[String],
    cwd: &Path,
) -> std::io::Result<tokio::process::Child> {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let ext = script_path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let clean_cwd = strip_windows_verbatim(cwd.to_path_buf());
    let clean_skill_dir = strip_windows_verbatim(skill_dir.to_path_buf());
    let script_str = script_path.to_string_lossy().to_string();

    let mut cmd = match ext.as_str() {
        "py" => {
            let mut c = Command::new("python");
            c.arg(&script_str).args(args);
            c
        }
        "js" | "cjs" | "mjs" => {
            let mut c = Command::new("node");
            c.arg(&script_str).args(args);
            c
        }
        "ts" => {
            let mut c = Command::new("npx.cmd");
            c.arg("tsx").arg(&script_str).args(args);
            c
        }
        "ps1" => {
            let mut c = Command::new("powershell.exe");
            c.args([
                "-NoLogo",
                "-NoProfile",
                "-NonInteractive",
                "-ExecutionPolicy",
                "Bypass",
                "-File",
                &script_str,
            ])
            .args(args);
            c
        }
        "bat" | "cmd" => {
            let mut c = Command::new("cmd.exe");
            c.arg("/C").arg(&script_str).args(args);
            c
        }
        "sh" => {
            let wsl_cwd = windows_to_wsl_path(&clean_cwd);
            let wsl_script = windows_to_wsl_path(script_path);
            let wsl_skill_dir = windows_to_wsl_path(&clean_skill_dir);
            let mut parts = vec![format!("'{}'", wsl_script.replace('\'', "'\\''"))];
            for a in args {
                parts.push(format!("'{}'", a.replace('\'', "'\\''")));
            }
            let bash_cmd = format!(
                "export SKILL_DIR='{}'; cd '{}' && bash {}",
                wsl_skill_dir.replace('\'', "'\\''"),
                wsl_cwd.replace('\'', "'\\''"),
                parts.join(" ")
            );
            let mut c = Command::new("wsl.exe");
            c.args(["-d", "Ubuntu", "--", "bash", "-lc", &bash_cmd]);
            c
        }
        _ => {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                format!("Unsupported script extension '.{ext}'"),
            ));
        }
    };

    cmd.current_dir(&clean_cwd)
        .env("SKILL_DIR", &clean_skill_dir)
        .env("PYTHONIOENCODING", "utf-8")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW)
        .kill_on_drop(true);
    cmd.spawn()
}

#[cfg(not(windows))]
fn spawn_script_for_ext(
    script_path: &Path,
    skill_dir: &Path,
    args: &[String],
    cwd: &Path,
) -> std::io::Result<tokio::process::Child> {
    let ext = script_path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let script_str = script_path.to_string_lossy().to_string();

    let mut cmd = match ext.as_str() {
        "py" => {
            let mut c = Command::new("python3");
            c.arg(&script_str).args(args);
            c
        }
        "js" | "cjs" | "mjs" => {
            let mut c = Command::new("node");
            c.arg(&script_str).args(args);
            c
        }
        "ts" => {
            let mut c = Command::new("npx");
            c.arg("tsx").arg(&script_str).args(args);
            c
        }
        "sh" => {
            let mut c = Command::new("bash");
            c.arg(&script_str).args(args);
            c
        }
        _ => {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                format!("Unsupported script extension '.{ext}'"),
            ));
        }
    };

    cmd.current_dir(cwd)
        .env("SKILL_DIR", skill_dir)
        .env("PYTHONIOENCODING", "utf-8")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .kill_on_drop(true);
    cmd.spawn()
}

/// Execute a bundled script belonging to an installed skill safely in workspace `cwd`.
#[allow(clippy::too_many_arguments)]
pub async fn run_skill_script(
    skills: &SkillRegistry,
    skill_name: &str,
    script_rel: &str,
    args: &[String],
    cwd_arg: Option<&str>,
    default_cwd: &Path,
    roots: &[PathBuf],
    timeout_secs: u64,
    max_output_chars: usize,
    cancel: CancellationToken,
) -> Value {
    let Some(skill_dir) = skills.skill_dir_for(skill_name) else {
        return json!({
            "ok": false,
            "error": format!("Skill '{skill_name}' not found. Call search_skills or load_skill first."),
        });
    };

    let script_path = match resolve_skill_script_path(&skill_dir, script_rel) {
        Ok(p) => p,
        Err(err) => {
            return json!({
                "ok": false,
                "skill": skill_name,
                "script": script_rel,
                "error": err,
            });
        }
    };

    let target_cwd = match cwd_arg.map(str::trim).filter(|s| !s.is_empty()) {
        Some(dir) => match guard_path(dir, roots) {
            Ok(p) if p.is_dir() => p,
            Ok(_) => {
                return json!({"ok": false, "error": format!("cwd is not a directory: {dir}")});
            }
            Err(err) => return json!({"ok": false, "error": err.to_string()}),
        },
        None => default_cwd.to_path_buf(),
    };

    let start = Instant::now();
    let mut child = match spawn_script_for_ext(&script_path, &skill_dir, args, &target_cwd) {
        Ok(c) => c,
        Err(err) => {
            return json!({
                "ok": false,
                "skill": skill_name,
                "script": script_path.to_string_lossy(),
                "error": format!("Failed to spawn skill script runtime: {err}"),
            });
        }
    };

    let pid = child.id();
    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let byte_cap = max_output_chars
        .saturating_mul(4)
        .saturating_add(65_536)
        .min(2 * 1024 * 1024);

    let wait_all = async {
        tokio::join!(
            child.wait(),
            read_capped(stdout_pipe, byte_cap),
            read_capped(stderr_pipe, byte_cap),
        )
    };
    let timeout_dur = Duration::from_secs(timeout_secs.max(1));

    tokio::select! {
        biased;
        _ = cancel.cancelled() => {
            kill_process_tree(pid);
            json!({
                "ok": false,
                "cancelled": true,
                "skill": skill_name,
                "script": script_rel,
                "error": "Skill script aborted by user interrupt.",
            })
        }
        res = tokio::time::timeout(timeout_dur, wait_all) => {
            let duration_ms = start.elapsed().as_millis() as u64;
            match res {
                Ok((Ok(status), (out_bytes, out_cap), (err_bytes, err_cap))) => {
                    let full_out = String::from_utf8_lossy(&out_bytes);
                    let full_err = String::from_utf8_lossy(&err_bytes);
                    let stdout: String = full_out.chars().take(max_output_chars).collect();
                    let stderr: String = full_err.chars().take(max_output_chars).collect();
                    let exit_code = status.code().unwrap_or(-1);
                    json!({
                        "ok": exit_code == 0,
                        "skill": skill_name,
                        "script": script_path.to_string_lossy(),
                        "cwd": strip_windows_verbatim(target_cwd).to_string_lossy(),
                        "exit_code": exit_code,
                        "stdout": stdout,
                        "stderr": stderr,
                        "duration_ms": duration_ms,
                        "truncated": out_cap || err_cap || full_out.chars().count() > max_output_chars,
                    })
                }
                Ok((Err(err), ..)) => {
                    kill_process_tree(pid);
                    json!({"ok": false, "skill": skill_name, "error": err.to_string()})
                }
                Err(_) => {
                    kill_process_tree(pid);
                    json!({
                        "ok": false,
                        "skill": skill_name,
                        "error": format!("Skill script timed out after {timeout_secs}s"),
                    })
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn confines_script_path_inside_scripts_dir() {
        let td = tempfile::tempdir().unwrap();
        let scripts = td.path().join("scripts");
        std::fs::create_dir_all(&scripts).unwrap();
        let ok_file = scripts.join("hello.py");
        std::fs::write(&ok_file, "print('hi')\n").unwrap();
        std::fs::write(td.path().join("outside.py"), "print('no')\n").unwrap();

        assert!(resolve_skill_script_path(td.path(), "hello.py").is_ok());
        assert!(resolve_skill_script_path(td.path(), "scripts/hello.py").is_ok());
        assert!(resolve_skill_script_path(td.path(), "../outside.py").is_err());
        assert!(resolve_skill_script_path(td.path(), "missing.py").is_err());
    }
}
