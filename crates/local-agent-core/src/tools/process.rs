use crate::tools::guard::{guard_path, strip_windows_verbatim};
use crate::tools::shell::{check_blocked, kill_process_tree, spawn_shell_command_interactive};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::ChildStdin;
use uuid::Uuid;

const MAX_RING_BYTES: usize = 128 * 1024;
const MAX_ACTIVE_PROCESSES: usize = 16;

struct ManagedProcess {
    cmd: String,
    cwd: String,
    pid: Option<u32>,
    stdin: Arc<tokio::sync::Mutex<Option<ChildStdin>>>,
    output: Arc<Mutex<Vec<u8>>>,
    exit_code: Arc<Mutex<Option<i32>>>,
}

impl Drop for ManagedProcess {
    fn drop(&mut self) {
        if self.exit_code.lock().ok().and_then(|g| *g).is_none() {
            kill_process_tree(self.pid);
        }
    }
}

/// Session/engine-scoped registry of background processes (auto-killed on drop).
#[derive(Default)]
pub struct ProcessRegistry {
    procs: Mutex<HashMap<String, ManagedProcess>>,
}

fn append_ring(buf: &Arc<Mutex<Vec<u8>>>, chunk: &[u8]) {
    let Ok(mut guard) = buf.lock() else {
        return;
    };
    guard.extend_from_slice(chunk);
    if guard.len() > MAX_RING_BYTES {
        let drop_n = guard.len() - MAX_RING_BYTES;
        guard.drain(0..drop_n);
    }
}

fn spawn_reader<R: AsyncRead + Unpin + Send + 'static>(
    reader: Option<R>,
    ring: Arc<Mutex<Vec<u8>>>,
) {
    let Some(mut r) = reader else {
        return;
    };
    tokio::spawn(async move {
        let mut tmp = [0u8; 4096];
        loop {
            match r.read(&mut tmp).await {
                Ok(0) | Err(_) => break,
                Ok(n) => append_ring(&ring, &tmp[..n]),
            }
        }
    });
}

impl ProcessRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub async fn start_process(
        &self,
        cmd: &str,
        cwd_arg: Option<&str>,
        shell_kind: Option<&str>,
        default_cwd: &Path,
        roots: &[PathBuf],
        blocked: &[String],
    ) -> Value {
        if let Some(hit) = check_blocked(cmd, blocked) {
            return json!({
                "ok": false,
                "blocked": true,
                "reason": format!("Command contains blocked pattern: '{hit}'"),
            });
        }

        let target_cwd = match cwd_arg.map(str::trim).filter(|s| !s.is_empty()) {
            Some(dir) => match guard_path(dir, roots) {
                Ok(p) if p.is_dir() => strip_windows_verbatim(p),
                Ok(_) => {
                    return json!({"ok": false, "error": format!("cwd is not a directory: {dir}")});
                }
                Err(err) => return json!({"ok": false, "error": err.to_string()}),
            },
            None => strip_windows_verbatim(default_cwd.to_path_buf()),
        };

        // Prune exited processes if registry is near cap.
        {
            let mut map = self.procs.lock().expect("process registry lock");
            if map.len() >= MAX_ACTIVE_PROCESSES {
                map.retain(|_, p| p.exit_code.lock().ok().and_then(|g| *g).is_none());
            }
            if map.len() >= MAX_ACTIVE_PROCESSES {
                return json!({
                    "ok": false,
                    "error": format!("Maximum concurrent background processes ({MAX_ACTIVE_PROCESSES}) reached. Stop an existing process first."),
                });
            }
        }

        let mut child = match spawn_shell_command_interactive(cmd, &target_cwd, shell_kind) {
            Ok(c) => c,
            Err(err) => return json!({"ok": false, "error": err.to_string()}),
        };

        let pid = child.id();
        let stdin = Arc::new(tokio::sync::Mutex::new(child.stdin.take()));
        let output = Arc::new(Mutex::new(Vec::new()));
        let exit_code = Arc::new(Mutex::new(None));
        spawn_reader(child.stdout.take(), output.clone());
        spawn_reader(child.stderr.take(), output.clone());

        let exit_clone = exit_code.clone();
        tokio::spawn(async move {
            let code = match child.wait().await {
                Ok(status) => status.code().unwrap_or(-1),
                Err(_) => -1,
            };
            if let Ok(mut g) = exit_clone.lock() {
                *g = Some(code);
            }
        });

        let proc_id = format!("proc_{}", &Uuid::new_v4().simple().to_string()[..8]);
        {
            let mut map = self.procs.lock().expect("process registry lock");
            map.insert(
                proc_id.clone(),
                ManagedProcess {
                    cmd: cmd.to_string(),
                    cwd: target_cwd.to_string_lossy().to_string(),
                    pid,
                    stdin,
                    output: output.clone(),
                    exit_code: exit_code.clone(),
                },
            );
        }

        // Brief grace wait so immediate startup logs or instant crashes are visible right away.
        tokio::time::sleep(std::time::Duration::from_millis(600)).await;
        let initial_out = {
            let g = output.lock().expect("ring lock");
            String::from_utf8_lossy(&g)
                .chars()
                .take(4_000)
                .collect::<String>()
        };
        let code = exit_code.lock().ok().and_then(|g| *g);

        json!({
            "ok": true,
            "process_id": proc_id,
            "pid": pid,
            "cwd": target_cwd.to_string_lossy(),
            "running": code.is_none(),
            "exit_code": code,
            "initial_output": initial_out,
        })
    }

    pub fn read_process_output(&self, process_id: &str, max_chars: usize) -> Value {
        let map = self.procs.lock().expect("process registry lock");
        let Some(proc) = map.get(process_id.trim()) else {
            let known: Vec<&String> = map.keys().collect();
            return json!({
                "ok": false,
                "error": format!("Unknown process_id '{process_id}'"),
                "known_processes": known,
            });
        };
        let cap = max_chars.clamp(200, 16_000);
        let raw = {
            let g = proc.output.lock().expect("ring lock");
            String::from_utf8_lossy(&g).into_owned()
        };
        let total = raw.chars().count();
        let tail: String = if total > cap {
            raw.chars().skip(total - cap).collect()
        } else {
            raw
        };
        let code = proc.exit_code.lock().ok().and_then(|g| *g);
        json!({
            "ok": true,
            "process_id": process_id,
            "cmd": proc.cmd,
            "cwd": proc.cwd,
            "pid": proc.pid,
            "running": code.is_none(),
            "exit_code": code,
            "output": tail,
            "truncated": total > cap,
        })
    }

    pub async fn send_input(
        &self,
        process_id: &str,
        input: &str,
        append_newline: bool,
        close_stdin: bool,
    ) -> Value {
        let (stdin_arc, output_arc, exit_arc) = {
            let map = self.procs.lock().expect("process registry lock");
            let Some(proc) = map.get(process_id.trim()) else {
                let known: Vec<&String> = map.keys().collect();
                return json!({
                    "ok": false,
                    "error": format!("Unknown process_id '{process_id}'"),
                    "known_processes": known,
                });
            };
            (proc.stdin.clone(), proc.output.clone(), proc.exit_code.clone())
        };

        if let Some(code) = exit_arc.lock().ok().and_then(|g| *g) {
            return json!({
                "ok": false,
                "process_id": process_id,
                "running": false,
                "exit_code": code,
                "error": format!("Process already exited with code {code}."),
            });
        }

        let prev_len = output_arc.lock().map(|g| g.len()).unwrap_or(0);
        {
            let mut guard = stdin_arc.lock().await;
            let Some(writer) = guard.as_mut() else {
                return json!({
                    "ok": false,
                    "process_id": process_id,
                    "error": "Process stdin is already closed.",
                });
            };
            let payload = if append_newline && !input.ends_with('\n') {
                format!("{input}\n")
            } else {
                input.to_string()
            };
            if let Err(err) = writer.write_all(payload.as_bytes()).await {
                return json!({"ok": false, "process_id": process_id, "error": format!("Failed writing stdin: {err}")});
            }
            if let Err(err) = writer.flush().await {
                return json!({"ok": false, "process_id": process_id, "error": format!("Failed flushing stdin: {err}")});
            }
            if close_stdin {
                *guard = None;
            }
        }

        tokio::time::sleep(std::time::Duration::from_millis(350)).await;
        let recent_output = {
            let g = output_arc.lock().expect("ring lock");
            let slice = if g.len() > prev_len { &g[prev_len..] } else { &g[..] };
            let s = String::from_utf8_lossy(slice).into_owned();
            let len = s.chars().count();
            if len > 4_000 {
                s.chars().skip(len - 4_000).collect()
            } else {
                s
            }
        };
        let code = exit_arc.lock().ok().and_then(|g| *g);
        json!({
            "ok": true,
            "process_id": process_id,
            "running": code.is_none(),
            "exit_code": code,
            "stdin_closed": close_stdin,
            "recent_output": recent_output,
        })
    }

    pub fn list_processes(&self) -> Value {
        let map = self.procs.lock().expect("process registry lock");
        let items: Vec<Value> = map
            .iter()
            .map(|(id, proc)| {
                let code = proc.exit_code.lock().ok().and_then(|g| *g);
                json!({
                    "process_id": id,
                    "cmd": proc.cmd,
                    "cwd": proc.cwd,
                    "pid": proc.pid,
                    "running": code.is_none(),
                    "exit_code": code,
                })
            })
            .collect();
        json!({
            "ok": true,
            "count": items.len(),
            "processes": items,
        })
    }

    pub fn stop_process(&self, process_id: &str) -> Value {
        let mut map = self.procs.lock().expect("process registry lock");
        let Some(proc) = map.remove(process_id.trim()) else {
            return json!({
                "ok": false,
                "error": format!("Unknown process_id '{process_id}'"),
            });
        };
        let was_running = proc.exit_code.lock().ok().and_then(|g| *g).is_none();
        if was_running {
            kill_process_tree(proc.pid);
        }
        let tail = {
            let g = proc.output.lock().expect("ring lock");
            let s = String::from_utf8_lossy(&g).into_owned();
            let len = s.chars().count();
            if len > 2_000 {
                s.chars().skip(len - 2_000).collect()
            } else {
                s
            }
        };
        json!({
            "ok": true,
            "process_id": process_id,
            "was_running": was_running,
            "stopped": true,
            "final_output_tail": tail,
        })
    }

    pub fn stop_all(&self) {
        let mut map = self.procs.lock().expect("process registry lock");
        for (_, proc) in map.drain() {
            kill_process_tree(proc.pid);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn starts_reads_and_stops_background_process() {
        let td = tempfile::tempdir().unwrap();
        let reg = ProcessRegistry::new();
        let roots = vec![td.path().to_path_buf()];
        #[cfg(windows)]
        let cmd = "Write-Output 'bg-ready'; Start-Sleep -Seconds 10";
        #[cfg(not(windows))]
        let cmd = "echo bg-ready; sleep 10";

        let started = reg
            .start_process(cmd, None, None, td.path(), &roots, &[])
            .await;
        assert_eq!(started["ok"], true);
        assert_eq!(started["running"], true);
        let pid = started["process_id"].as_str().unwrap().to_string();

        let read = reg.read_process_output(&pid, 2000);
        assert_eq!(read["ok"], true);
        assert!(read["output"].as_str().unwrap().contains("bg-ready"));

        let stopped = reg.stop_process(&pid);
        assert_eq!(stopped["ok"], true);
        assert_eq!(stopped["stopped"], true);

        // Interactive stdin test
        #[cfg(windows)]
        let echo_cmd = "$line = [Console]::In.ReadLine(); Write-Output \"GOT:$line\"";
        #[cfg(not(windows))]
        let echo_cmd = "read line; echo \"GOT:$line\"";
        let started2 = reg
            .start_process(echo_cmd, None, None, td.path(), &roots, &[])
            .await;
        assert_eq!(started2["ok"], true);
        let pid2 = started2["process_id"].as_str().unwrap().to_string();
        let sent = reg.send_input(&pid2, "hello-stdin", true, true).await;
        assert_eq!(sent["ok"], true);
        assert!(sent["recent_output"].as_str().unwrap_or("").contains("GOT:hello-stdin"));
        let listed = reg.list_processes();
        assert_eq!(listed["ok"], true);
        assert_eq!(listed["count"], 1);
    }
}
