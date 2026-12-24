use crate::tools::{is_mutating_tool, is_mutating_tool_call};
use crate::types::{AgentEvent, DiffPreview, HitlResponse, SafetyMode};
use chrono::Utc;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

/// Non-deadlocking Human-in-the-Loop (HITL) approval gate.
///
/// Pre-registers a `tokio::sync::oneshot::Sender` before emitting the UI/CLI event
/// and races the wait against `CancellationToken::cancelled()` so interrupting,
/// resetting a session, or closing the app never hangs waiting on a user click.
#[derive(Debug, Default)]
pub struct HitlGate {
    pending: Mutex<HashMap<String, oneshot::Sender<HitlResponse>>>,
    seq: AtomicU64,
}

impl HitlGate {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn next_action_id(&self, name: &str) -> String {
        let n = self.seq.fetch_add(1, Ordering::Relaxed) + 1;
        let ms = Utc::now().timestamp_millis();
        format!("action_{ms}_{n}_{name}")
    }

    /// Deliver user approval/feedback/answer to a waiting HITL action.
    pub fn submit_response(&self, action_id: &str, response: HitlResponse) -> bool {
        let tx = {
            let mut map = self.pending.lock().expect("hitl pending mutex");
            map.remove(action_id)
        };
        if let Some(sender) = tx {
            sender.send(response).is_ok()
        } else {
            false
        }
    }

    /// Cancel and drop all pending HITL waiters immediately (returns `None` to waiters,
    /// avoiding any race with `CancellationToken` or fake rejection feedback).
    pub fn cancel_all(&self) {
        let mut map = self.pending.lock().expect("hitl pending mutex");
        map.clear();
    }

    pub fn has_pending(&self) -> bool {
        !self.pending.lock().expect("hitl pending mutex").is_empty()
    }

    /// Register oneshot channel BEFORE sending `event`, then await user response or cancellation.
    pub async fn await_response(
        &self,
        event_tx: &mpsc::UnboundedSender<AgentEvent>,
        action_id: String,
        event: AgentEvent,
        cancel: &CancellationToken,
    ) -> Option<HitlResponse> {
        let (tx, rx) = oneshot::channel();
        {
            let mut map = self.pending.lock().expect("hitl pending mutex");
            map.insert(action_id.clone(), tx);
        }

        if event_tx.send(event).is_err() {
            let mut map = self.pending.lock().expect("hitl pending mutex");
            map.remove(&action_id);
            return None;
        }

        let outcome = tokio::select! {
            biased;
            _ = cancel.cancelled() => None,
            res = rx => res.ok(),
        };

        {
            let mut map = self.pending.lock().expect("hitl pending mutex");
            map.remove(&action_id);
        }
        outcome
    }

    /// Determine whether a tool call requires user confirmation under `safety_mode`.
    /// Mutating tools ALWAYS require approval in `Safe` and `Strict` modes (even if emitted by subagents).
    pub fn tool_needs_approval(
        safety_mode: SafetyMode,
        tool_name: &str,
        _readonly_for_subagent: bool,
    ) -> bool {
        if tool_name == "ask_user" {
            return true;
        }
        match safety_mode {
            SafetyMode::Strict => true,
            SafetyMode::Safe => is_mutating_tool(tool_name),
            SafetyMode::Auto => false,
        }
    }

    /// Action-aware HITL check for v2.0 consolidated multi-action tools (`manage_process`, `clipboard`, `manage_schedule`).
    pub fn tool_needs_approval_with_args(
        safety_mode: SafetyMode,
        tool_name: &str,
        args: &serde_json::Value,
    ) -> bool {
        if tool_name == "ask_user" {
            return true;
        }
        match safety_mode {
            SafetyMode::Strict => true,
            SafetyMode::Safe => is_mutating_tool_call(tool_name, args),
            SafetyMode::Auto => false,
        }
    }

    pub fn build_approval_event(
        action_id: String,
        tool_name: &str,
        args: serde_json::Value,
        diff_preview: Option<DiffPreview>,
    ) -> AgentEvent {
        if tool_name == "ask_user" {
            let question = args
                .get("question")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("")
                .to_string();
            let options: Vec<String> = args
                .get("options")
                .and_then(serde_json::Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().map(|s| s.trim().to_string()))
                        .filter(|s| !s.is_empty())
                        .collect()
                })
                .unwrap_or_default();
            let multi_select = args
                .get("multi_select")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false);
            AgentEvent::AskUser {
                action_id,
                question,
                options,
                multi_select,
            }
        } else {
            AgentEvent::ToolApprovalRequired {
                action_id,
                name: tool_name.to_string(),
                args,
                diff_preview,
            }
        }
    }
}
