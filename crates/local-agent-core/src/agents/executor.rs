use crate::context::{compute_safe_max_tokens, fit_messages_to_budget_with_offload};
use crate::providers::{ChatRequest, LlmProvider};
use crate::tools::{parse_tool_call_args, summarize_tool_result};
use crate::types::{
    AgentEvent, AttachmentKind, AttachmentRef, ChatMessage, ProviderChunk, Subtask, ToolCall,
    UsageMetrics,
};
use chrono::Utc;
use futures_util::StreamExt;
use serde_json::Value;
use std::future::Future;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone)]
pub struct ToolRecord {
    pub name: String,
    pub ok: bool,
    pub args: Value,
    pub error: String,
}

#[derive(Debug, Clone)]
pub struct ExecutionReport {
    pub subtask_id: Option<usize>,
    pub last_response: String,
    /// Every non-empty assistant response emitted across turns in this execution.
    pub assistant_turns: Vec<String>,
    /// Any live user steering messages applied mid-loop during this execution.
    pub user_steers: Vec<String>,
    pub tool_records: Vec<ToolRecord>,
    pub evidence_snippets: Vec<String>,
    pub provider_error: Option<String>,
    pub interrupted: bool,
    pub masked_observations: usize,
}

impl ExecutionReport {
    /// Returns the substantive deliverable response for persistence & downstream consumers.
    /// Prevents a brief post-steer/post-tool-rejection confirmation (e.g. "Understood, not saving.")
    /// from erasing a much longer briefing/deliverable produced in an earlier turn of the same run.
    pub fn deliverable_response(&self) -> String {
        if self.assistant_turns.len() <= 1 {
            return self.last_response.clone();
        }
        let last = self.assistant_turns.last().map(String::as_str).unwrap_or("");
        let longest_earlier = self.assistant_turns[..self.assistant_turns.len() - 1]
            .iter()
            .max_by_key(|s| s.chars().count())
            .map(String::as_str)
            .unwrap_or("");
        let last_len = last.chars().count();
        let earlier_len = longest_earlier.chars().count();
        // If an earlier turn produced substantive content (>= 400 chars and >= 2x the final ack),
        // preserve both so neither CriticAgent nor session history loses the actual deliverable.
        if earlier_len >= 400 && earlier_len >= last_len.saturating_mul(2) {
            if last.trim().is_empty() {
                longest_earlier.to_string()
            } else {
                format!("{}\n\n---\n\n{}", longest_earlier.trim(), last.trim())
            }
        } else {
            self.last_response.clone()
        }
    }

    /// Returns all non-empty assistant messages from this execution so CriticAgent sees
    /// every turn (including prose written before a rejected tool call or live steer).
    pub fn full_assistant_transcript(&self) -> String {
        if self.assistant_turns.is_empty() {
            return self.last_response.clone();
        }
        if self.assistant_turns.len() == 1 {
            return self.assistant_turns[0].clone();
        }
        self.assistant_turns
            .iter()
            .enumerate()
            .map(|(i, text)| format!("[Assistant Turn {}]\n{}", i + 1, text.trim()))
            .collect::<Vec<_>>()
            .join("\n\n")
    }
}

pub struct LoopOptions {
    pub max_turns: usize,
    pub enable_thinking: bool,
    pub context_window: usize,
    pub context_label: String,
    pub trigger_pct: f64,
    pub target_pct: f64,
    pub max_output_tokens: usize,
    pub subtask_id: Option<usize>,
    pub emit_turn_start: bool,
    pub emit_interrupted_event: bool,
    pub tools: Vec<Value>,
    pub offload_dir: Option<PathBuf>,
    pub observation_offload_bytes: usize,
    /// Live per-session steering queue drained between every tool turn (Light + Deep Mode).
    pub redirect_queue: Option<Arc<Mutex<Vec<String>>>>,
    /// Optional uploaded image/doc attachments belonging to the active user turn.
    pub user_attachments: Vec<AttachmentRef>,
}

/// Unified execution specialist powering both Light Assistant turns and Deep Mode subtasks.
pub struct ExecutorAgent {
    pub max_turns_direct: usize,
    pub max_turns_subtask: usize,
}

impl ExecutorAgent {
    pub fn new(max_turns_direct: usize, max_turns_subtask: usize) -> Self {
        Self {
            max_turns_direct: max_turns_direct.max(1),
            max_turns_subtask: max_turns_subtask.max(1),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn execute_direct<F, Fut, E>(
        &self,
        provider: &dyn LlmProvider,
        static_system_prompt: &str,
        tail_working_memory: Option<&str>,
        user_prompt: &str,
        prior_attempt_context: Option<&str>,
        retry_guidance: Option<&str>,
        prior_conversation: &[ChatMessage],
        opts: LoopOptions,
        event_tx: &mpsc::UnboundedSender<AgentEvent>,
        cancel: &CancellationToken,
        run_tool: F,
        on_evidence: E,
    ) -> ExecutionReport
    where
        F: FnMut(String, Value, ToolCall) -> Fut,
        Fut: Future<Output = Value>,
        E: FnMut(String),
    {
        // KV-cache-friendly layout:
        // [0] Static immutable System prompt
        // [1..k] Sliding window of last 1-2 raw conversation turns
        // [k+1] Dynamic tail <working_memory> + active user prompt (+ optional prior attempt & Critic feedback)
        let mut history = Vec::with_capacity(prior_conversation.len() + 3);
        history.push(ChatMessage::system(static_system_prompt));
        history.extend_from_slice(prior_conversation);

        let mut active_parts = Vec::new();
        if let Some(mem) = tail_working_memory
            && !mem.trim().is_empty()
        {
            active_parts.push(format!("<working_memory>\n{}\n</working_memory>", mem.trim()));
        }
        active_parts.push(user_prompt.to_string());
        if let Some(prev) = prior_attempt_context
            && !prev.trim().is_empty()
        {
            active_parts.push(format!(
                "Your Previous Attempt (reuse gathered facts/draft instead of starting from scratch):\n{}",
                prev.trim()
            ));
        }
        if let Some(guidance) = retry_guidance
            && !guidance.trim().is_empty()
        {
            active_parts.push(format!(
                "CriticAgent Verification Feedback (MUST fully address this before finishing):\n{}",
                guidance.trim()
            ));
        }
        let user_msg = if opts.user_attachments.is_empty() {
            ChatMessage::user(active_parts.join("\n\n"))
        } else {
            ChatMessage::user_with_attachments(
                active_parts.join("\n\n"),
                opts.user_attachments.clone(),
            )
        };
        history.push(user_msg);

        self.run_tool_loop(provider, history, opts, event_tx, cancel, run_tool, on_evidence)
            .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn execute_subtask<F, Fut, E>(
        &self,
        provider: &dyn LlmProvider,
        static_system_prompt: &str,
        tail_working_memory: Option<&str>,
        manual_skill_block: Option<&str>,
        subtask: &Subtask,
        prior_evidence: &[String],
        prior_conversation: &[ChatMessage],
        prior_attempt_context: Option<&str>,
        retry_guidance: &str,
        opts: LoopOptions,
        event_tx: &mpsc::UnboundedSender<AgentEvent>,
        cancel: &CancellationToken,
        run_tool: F,
        on_evidence: E,
    ) -> ExecutionReport
    where
        F: FnMut(String, Value, ToolCall) -> Fut,
        Fut: Future<Output = Value>,
        E: FnMut(String),
    {
        let mut task_lines = Vec::new();
        if let Some(mem) = tail_working_memory
            && !mem.trim().is_empty()
        {
            task_lines.push(format!("<working_memory>\n{}\n</working_memory>", mem.trim()));
            task_lines.push(String::new());
        }
        if let Some(sb) = manual_skill_block
            && !sb.trim().is_empty()
        {
            task_lines.push(sb.trim().to_string());
            task_lines.push(String::new());
        }
        task_lines.push("Please complete this sub-task assigned by PlannerAgent:".to_string());
        task_lines.push(format!("**[{}] {}**", subtask.id, subtask.title));
        task_lines.push(String::new());
        task_lines.push(subtask.scope.clone());

        if !prior_evidence.is_empty() {
            let start = prior_evidence.len().saturating_sub(8);
            task_lines.push(String::new());
            task_lines.push(
                "Verified Tool Evidence from Previous Sub-Tasks (use these exact facts — do NOT invent missing values):"
                    .to_string(),
            );
            for e in &prior_evidence[start..] {
                task_lines.push(format!("- {e}"));
            }
        }
        if let Some(prev) = prior_attempt_context
            && !prev.trim().is_empty()
        {
            task_lines.push(String::new());
            task_lines.push(format!(
                "Your Previous Attempt on This Sub-Task (reuse gathered facts/draft instead of repeating tool calls unnecessarily):\n{}",
                prev.trim()
            ));
        }
        if !retry_guidance.trim().is_empty() {
            task_lines.push(String::new());
            task_lines.push(
                "CriticAgent Feedback from Previous Attempt(s) (MUST address every item before finishing):"
                    .to_string(),
            );
            task_lines.push(retry_guidance.to_string());
        }

        let mut history = Vec::with_capacity(prior_conversation.len() + 2);
        history.push(ChatMessage::system(static_system_prompt));
        history.extend_from_slice(prior_conversation);
        let task_msg = if opts.user_attachments.is_empty() {
            ChatMessage::user(task_lines.join("\n"))
        } else {
            ChatMessage::user_with_attachments(
                task_lines.join("\n"),
                opts.user_attachments.clone(),
            )
        };
        history.push(task_msg);

        self.run_tool_loop(provider, history, opts, event_tx, cancel, run_tool, on_evidence)
            .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_tool_loop<F, Fut, E>(
        &self,
        provider: &dyn LlmProvider,
        mut history: Vec<ChatMessage>,
        opts: LoopOptions,
        event_tx: &mpsc::UnboundedSender<AgentEvent>,
        cancel: &CancellationToken,
        mut run_tool: F,
        mut on_evidence: E,
    ) -> ExecutionReport
    where
        F: FnMut(String, Value, ToolCall) -> Fut,
        Fut: Future<Output = Value>,
        E: FnMut(String),
    {
        let all_tools = opts.tools;
        let redirect_queue = opts.redirect_queue;
        let mut tool_records = Vec::new();
        let mut evidence_snippets = Vec::new();
        let mut last_assistant_text = String::new();
        let mut assistant_turns: Vec<String> = Vec::new();
        let mut user_steers: Vec<String> = Vec::new();
        let mut last_turn_had_tools = false;
        let mut empty_recoveries = 0usize;
        let mut length_continuations = 0usize;
        let mut steer_continuations = 0usize;
        let mut masked_observations = 0usize;

        let drain_steers = |queue: &Option<Arc<Mutex<Vec<String>>>>| -> Option<String> {
            let q = queue.as_ref()?;
            let mut guard = q.lock().ok()?;
            if guard.is_empty() {
                return None;
            }
            let joined = guard.drain(..).collect::<Vec<_>>().join("\n");
            let trimmed = joined.trim().to_string();
            if trimmed.is_empty() { None } else { Some(trimmed) }
        };

        let mut turn = 0usize;
        while turn < opts.max_turns + steer_continuations {
            if cancel.is_cancelled() {
                if opts.emit_interrupted_event {
                    let _ = event_tx.send(AgentEvent::Interrupted {
                        message: "Execution halted by user.".to_string(),
                    });
                }
                return ExecutionReport {
                    subtask_id: opts.subtask_id,
                    last_response: last_assistant_text,
                    assistant_turns,
                    user_steers,
                    tool_records,
                    evidence_snippets,
                    provider_error: None,
                    interrupted: true,
                    masked_observations,
                };
            }

            // Drain any live user steering queued BEFORE this LLM turn (immediate mid-loop steer!).
            if let Some(steer) = drain_steers(&redirect_queue) {
                user_steers.push(steer.clone());
                let _ = event_tx.send(AgentEvent::UserSteered {
                    message: steer.clone(),
                    timestamp: Utc::now().to_rfc3339(),
                });
                history.push(ChatMessage::user(format!(
                    "[LIVE USER STEERING — follow these instructions immediately]:\n{steer}"
                )));
            }

            if opts.emit_turn_start {
                let _ = event_tx.send(AgentEvent::TurnStart { round: turn + 1 });
            }
            turn += 1;

            let tools_opt = if all_tools.is_empty() {
                None
            } else {
                Some(all_tools.as_slice())
            };
            let budget = fit_messages_to_budget_with_offload(
                &history,
                opts.context_window,
                tools_opt,
                opts.trigger_pct,
                opts.target_pct,
                4,
                500,
                opts.offload_dir.as_deref(),
                opts.observation_offload_bytes,
            );
            history = budget.messages;
            if budget.evicted_count > 0 {
                masked_observations += budget.evicted_count;
                let _ = event_tx.send(AgentEvent::Status {
                    message: format!(
                        "Masked/compacted {} older observation(s) to stay within {} (~{} tokens).",
                        budget.evicted_count, opts.context_label, budget.estimated_tokens
                    ),
                });
            }

            let _ = event_tx.send(AgentEvent::UsageMetrics {
                metrics: UsageMetrics {
                    estimated_input_tokens: budget.estimated_tokens,
                    context_window: opts.context_window,
                    output_tokens_est: 0,
                    ttft_ms: None,
                    tok_per_sec: None,
                },
            });

            let safe_max = compute_safe_max_tokens(
                budget.estimated_tokens,
                opts.context_window,
                Some(opts.max_output_tokens),
                256,
                512,
            );

            let req = ChatRequest {
                messages: history.clone(),
                tools: tools_opt.map(|s| s.to_vec()),
                temperature: 0.7,
                enable_thinking: opts.enable_thinking,
                max_tokens: Some(safe_max),
            };

            let mut current_text = String::new();
            let mut tool_calls: Vec<ToolCall> = Vec::new();
            let mut finish_reason: Option<String> = None;

            let mut stream = provider.chat_stream(req, cancel.clone());
            while let Some(chunk) = stream.next().await {
                if cancel.is_cancelled() {
                    break;
                }
                match chunk {
                    ProviderChunk::Token { content } => {
                        current_text.push_str(&content);
                        let _ = event_tx.send(AgentEvent::Token { content });
                    }
                    ProviderChunk::Thinking { content } => {
                        let _ = event_tx.send(AgentEvent::Thinking { content });
                    }
                    ProviderChunk::ToolCall { tool_call } => {
                        tool_calls.push(tool_call);
                    }
                    ProviderChunk::Status { message } => {
                        let _ = event_tx.send(AgentEvent::Status { message });
                    }
                    ProviderChunk::Done {
                        content: done_content,
                        finish_reason: fr,
                        ttft_ms,
                        tok_per_sec,
                        output_tokens_est,
                        ..
                    } => {
                        finish_reason = fr;
                        // Phase 0 fix: sync stripped inline-<tool_call> content or non-streamed text
                        if (!tool_calls.is_empty() && done_content != current_text)
                            || (current_text.is_empty() && !done_content.is_empty())
                        {
                            current_text = done_content;
                        }
                        let _ = event_tx.send(AgentEvent::UsageMetrics {
                            metrics: UsageMetrics {
                                estimated_input_tokens: budget.estimated_tokens,
                                context_window: opts.context_window,
                                output_tokens_est,
                                ttft_ms,
                                tok_per_sec,
                            },
                        });
                    }
                    ProviderChunk::Error { error } => {
                        let _ = event_tx.send(AgentEvent::Error {
                            error: error.clone(),
                        });
                        return ExecutionReport {
                            subtask_id: opts.subtask_id,
                            last_response: last_assistant_text,
                            assistant_turns,
                            user_steers,
                            tool_records,
                            evidence_snippets,
                            provider_error: Some(error),
                            interrupted: false,
                            masked_observations,
                        };
                    }
                }
            }

            if cancel.is_cancelled() {
                if opts.emit_interrupted_event {
                    let _ = event_tx.send(AgentEvent::Interrupted {
                        message: "Execution halted by user.".to_string(),
                    });
                }
                return ExecutionReport {
                    subtask_id: opts.subtask_id,
                    last_response: last_assistant_text,
                    assistant_turns,
                    user_steers,
                    tool_records,
                    evidence_snippets,
                    provider_error: None,
                    interrupted: true,
                    masked_observations,
                };
            }

            let accumulated = current_text.trim().to_string();
            if !accumulated.is_empty() {
                last_assistant_text = accumulated.clone();
                assistant_turns.push(accumulated.clone());
            }

            if !tool_calls.is_empty() {
                last_turn_had_tools = true;
                history.push(ChatMessage::assistant_with_tools(
                    accumulated,
                    tool_calls.clone(),
                ));
                for tc in tool_calls {
                    if cancel.is_cancelled() {
                        break;
                    }
                    let args = parse_tool_call_args(&tc);
                    let name = tc.function.name.clone();
                    let result = run_tool(name.clone(), args.clone(), tc.clone()).await;

                    let mut ok_flag = result.get("ok").and_then(Value::as_bool).unwrap_or(false);
                    if (name == "run_command" || name == "run_skill_script")
                        && ok_flag
                        && result.get("exit_code").and_then(Value::as_i64).unwrap_or(0) != 0
                    {
                        ok_flag = false;
                    }
                    let err_txt = result
                        .get("error")
                        .or_else(|| result.get("stderr"))
                        .or_else(|| result.get("reason"))
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();

                    tool_records.push(ToolRecord {
                        name: name.clone(),
                        ok: ok_flag,
                        args,
                        error: err_txt,
                    });
                    let summary_line = summarize_tool_result(&name, &result);
                    evidence_snippets.push(summary_line.clone());
                    on_evidence(summary_line);

                    let vision_img_att = result
                        .get("vision_image_path")
                        .and_then(Value::as_str)
                        .map(|p| AttachmentRef {
                            id: format!("img_{}", tc.id),
                            filename: std::path::Path::new(p)
                                .file_name()
                                .and_then(|s| s.to_str())
                                .unwrap_or("image")
                                .to_string(),
                            mime_type: result
                                .get("mime_type")
                                .and_then(Value::as_str)
                                .unwrap_or("image/png")
                                .to_string(),
                            kind: AttachmentKind::Image,
                            path: p.to_string(),
                            size_bytes: result.get("size_bytes").and_then(Value::as_u64).unwrap_or(0),
                        });

                    history.push(ChatMessage::tool(tc.id, name, result.to_string()));
                    if let Some(att) = vision_img_att {
                        history.push(ChatMessage::user_with_attachments(
                            format!(
                                "[Visual image loaded by read_file: `{}`. Inspect this image directly to answer the user.]",
                                att.filename
                            ),
                            vec![att],
                        ));
                    }
                }
            } else if finish_reason.as_deref() == Some("length") && length_continuations < 3 {
                length_continuations += 1;
                last_turn_had_tools = false;
                if !accumulated.is_empty() {
                    history.push(ChatMessage::assistant(accumulated));
                }
                let _ = event_tx.send(AgentEvent::Status {
                    message: format!(
                        "Model hit output length limit — auto-continuing ({}/3)...",
                        length_continuations
                    ),
                });
                history.push(ChatMessage::user(
                    "Your previous response hit the output length limit. Continue cleanly from exactly where you stopped — if writing a long file, append the next chunk using write_file(append=true).",
                ));
            } else if accumulated.is_empty() && empty_recoveries < 1 {
                empty_recoveries += 1;
                last_turn_had_tools = false;
                let reason_hint = if finish_reason.as_deref() == Some("length") {
                    "hit max output length while thinking"
                } else {
                    "returned no final text"
                };
                let status_suffix = if opts.subtask_id.is_some() {
                    "requesting direct subtask summary..."
                } else {
                    "requesting direct final answer..."
                };
                let _ = event_tx.send(AgentEvent::Status {
                    message: format!("Model {reason_hint} — {status_suffix}"),
                });
                let nudge = if opts.subtask_id.is_some() {
                    "Please provide your concise summary/result for this sub-task directly now."
                } else {
                    "Please provide your final answer directly now based on the information gathered above."
                };
                history.push(ChatMessage::user(nudge));
            } else {
                last_turn_had_tools = false;
                history.push(ChatMessage::assistant(accumulated));
                // If user sent a live steering message while the final answer was streaming,
                // honor it immediately with a follow-up turn instead of exiting!
                if let Some(steer) = drain_steers(&redirect_queue)
                    && steer_continuations < 3
                {
                    steer_continuations += 1;
                    user_steers.push(steer.clone());
                    let _ = event_tx.send(AgentEvent::UserSteered {
                        message: steer.clone(),
                        timestamp: Utc::now().to_rfc3339(),
                    });
                    history.push(ChatMessage::user(format!(
                        "[LIVE USER STEERING — adjust your response/actions immediately]:\n{steer}"
                    )));
                    continue;
                }
                break;
            }
        }

        if cancel.is_cancelled() {
            if opts.emit_interrupted_event {
                let _ = event_tx.send(AgentEvent::Interrupted {
                    message: "Execution halted by user.".to_string(),
                });
            }
            return ExecutionReport {
                subtask_id: opts.subtask_id,
                last_response: last_assistant_text,
                assistant_turns,
                user_steers,
                tool_records,
                evidence_snippets,
                provider_error: None,
                interrupted: true,
                masked_observations,
            };
        }

        // Guaranteed final synthesis turn if max_turns exhausted right after tool calls
        if last_turn_had_tools && !cancel.is_cancelled() {
            let prefix = if opts.subtask_id.is_some() {
                "Reached sub-task tool limit"
            } else {
                "Reached tool-call limit"
            };
            let _ = event_tx.send(AgentEvent::Status {
                message: format!("{prefix} ({} turns) — generating final answer...", opts.max_turns),
            });
            let synth_prompt = if opts.subtask_id.is_some() {
                "You have reached the tool-call limit for this sub-task. Summarize what you completed and observed clearly now."
            } else {
                "You have reached the tool-call limit for this turn. Using everything gathered above, write a complete, clear final answer now."
            };
            history.push(ChatMessage::user(synth_prompt));

            let budget = fit_messages_to_budget_with_offload(
                &history,
                opts.context_window,
                None,
                opts.trigger_pct,
                opts.target_pct,
                4,
                500,
                opts.offload_dir.as_deref(),
                opts.observation_offload_bytes,
            );
            history = budget.messages;
            masked_observations += budget.evicted_count;
            let safe_max = compute_safe_max_tokens(
                budget.estimated_tokens,
                opts.context_window,
                Some(opts.max_output_tokens),
                256,
                512,
            );
            let req = ChatRequest {
                messages: history,
                tools: None,
                temperature: 0.5,
                enable_thinking: false,
                max_tokens: Some(safe_max),
            };
            let mut synth_text = String::new();
            let mut stream = provider.chat_stream(req, cancel.clone());
            while let Some(chunk) = stream.next().await {
                if cancel.is_cancelled() {
                    break;
                }
                match chunk {
                    ProviderChunk::Token { content } => {
                        synth_text.push_str(&content);
                        let _ = event_tx.send(AgentEvent::Token { content });
                    }
                    ProviderChunk::Thinking { content } => {
                        let _ = event_tx.send(AgentEvent::Thinking { content });
                    }
                    ProviderChunk::Status { message } => {
                        let _ = event_tx.send(AgentEvent::Status { message });
                    }
                    ProviderChunk::Done { content, .. }
                        if synth_text.is_empty() && !content.is_empty() =>
                    {
                        synth_text = content;
                    }
                    ProviderChunk::Error { error } => {
                        let _ = event_tx.send(AgentEvent::Error {
                            error: error.clone(),
                        });
                        return ExecutionReport {
                            subtask_id: opts.subtask_id,
                            last_response: last_assistant_text,
                            assistant_turns,
                            user_steers,
                            tool_records,
                            evidence_snippets,
                            provider_error: Some(error),
                            interrupted: false,
                            masked_observations,
                        };
                    }
                    _ => {}
                }
            }
            if cancel.is_cancelled() {
                if opts.emit_interrupted_event {
                    let _ = event_tx.send(AgentEvent::Interrupted {
                        message: "Execution halted by user.".to_string(),
                    });
                }
                return ExecutionReport {
                    subtask_id: opts.subtask_id,
                    last_response: last_assistant_text,
                    assistant_turns,
                    user_steers,
                    tool_records,
                    evidence_snippets,
                    provider_error: None,
                    interrupted: true,
                    masked_observations,
                };
            }
            let trimmed = synth_text.trim().to_string();
            if !trimmed.is_empty() {
                last_assistant_text = trimmed.clone();
                assistant_turns.push(trimmed);
            }
        }

        ExecutionReport {
            subtask_id: opts.subtask_id,
            last_response: last_assistant_text,
            assistant_turns,
            user_steers,
            tool_records,
            evidence_snippets,
            provider_error: None,
            interrupted: cancel.is_cancelled(),
            masked_observations,
        }
    }
}
