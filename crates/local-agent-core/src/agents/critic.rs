use crate::agents::executor::ExecutionReport;
use crate::agents::planner::extract_json_object;
use crate::context::{compute_safe_max_tokens, fit_messages_to_budget};
use crate::providers::{ChatRequest, LlmProvider};
use crate::tools::{parse_tool_call_args, tools_schema, ToolSubset};
use crate::types::{ChatMessage, ProviderChunk, Subtask, ToolCall};
use futures_util::StreamExt;
use serde_json::Value;
use std::future::Future;
use tokio_util::sync::CancellationToken;

const CRITIC_PROMPT: &str = "\
You are CriticAgent in a general-purpose multi-agent assistant (reviewing ExecutorAgent's work).
Current date: {current_date}
Judge objectively whether ExecutorAgent genuinely and completely satisfied the target task based on observed evidence.

Original User Request:
{original_request}

Recent Conversation History (prior turns in this session — use for follow-ups like 'make section 2 shorter'):
{recent_conversation}

Working Memory / Rolling Summary:
{rolling_summary}

Live User Steers & Tool Rejections During This Run (MUST honor user overrides!):
{user_steers}

Target Task:
  ID: {subtask_id}
  Title: {title}
  Scope: {scope}

ExecutorAgent Output & Observed Tool Evidence (includes ALL assistant turns from this attempt):
---
{agent_summary}
---

Verification rules:
{scope_boundary_rule}
- You have read-only inspection tools (stat_file, read_file, read_file_lines, read_scratchpad, read_history, list_dir, list_tree, search_in_files, diff_files) to inspect created/edited files and verify actual content, `word_count`, or earlier conversation turns.
- **User overrides, clarification & approval rules (CRITICAL):**
  - If the user rejected a tool action (e.g., rejected `write_file` saying 'no need to save as document'), answered `ask_user` with instructions (e.g., 'already verified — finish up'), or sent a live steering instruction, HONOR the user's override — NEVER penalize ExecutorAgent for obeying the user's explicit instruction/rejection/steer, and inspect ALL assistant turns above (not just a brief closing acknowledgment turn)!
  - If ExecutorAgent wrote clarification questions to the user in plain prose instead of calling `ask_user`, do NOT instruct it to guess or invent user preferences! Set `satisfied=false` and set `next_action` to: 'Call the `ask_user` tool with your concise clarification question(s) so the user can answer directly, then complete the task using their answer.'
  - If the Original User Request explicitly asked to pause/wait for user review or approval before building (e.g., 'plan first, do not start building yet') and the requested planning artifacts are complete, mark `satisfied=true`.
  - Ensure your `satisfied` boolean strictly matches your `reason` (never write a reason saying the task succeeded while setting `satisfied=false`).
- Mark satisfied=false if:
  1. Any created file contains placeholders, stubs, `TODO`, `[insert ...]`, or outlines when full content was requested.
  2. Quantitative requirements were not met (e.g., requested ~3,000 words but `stat_file` shows only 800 words — tell ExecutorAgent the exact current word count and instruct it to append the missing words via `write_file(append=true)`).
  3. A required tool failed without recovery (excluding tools explicitly rejected by the user!), an expected deliverable was not created/verified, or claims contradict observed evidence.
- Keep `needs_replan=false` unless the task itself is genuinely impossible without PlannerAgent changing the DAG. For normal missing content, errors, or quality fixes, set `needs_replan=false` and give a specific, actionable `next_action`.

Reply with ONLY a valid JSON object:
{
  \"satisfied\": true | false,
  \"reason\": \"one concise sentence grounded in tool/file evidence\",
  \"next_action\": \"specific instruction for ExecutorAgent retry (empty if satisfied)\",
  \"needs_replan\": false
}";

/// Extra session context handed to CriticAgent so it never judges follow-ups,
/// live steers, or HITL rejections blind.
#[derive(Debug, Clone, Default)]
pub struct CriticContext {
    pub recent_conversation: String,
    pub rolling_summary: String,
    pub user_steers: Vec<String>,
}

/// Keep both the start (60%) and end (40%) of long text when bounding to `max_chars`
/// so CriticAgent never misses sources, citations, or conclusions at the end.
pub fn clip_head_and_tail(text: &str, max_chars: usize) -> String {
    let total = text.chars().count();
    if total <= max_chars || max_chars < 200 {
        return text.chars().take(max_chars).collect();
    }
    let head_len = (max_chars * 60) / 100;
    let tail_len = max_chars.saturating_sub(head_len + 64);
    let head: String = text.chars().take(head_len).collect();
    let tail: String = text
        .chars()
        .skip(total.saturating_sub(tail_len))
        .collect();
    let omitted = total.saturating_sub(head_len + tail_len);
    format!("{head}\n\n[... middle {omitted} chars omitted for budget ...]\n\n{tail}")
}

#[derive(Debug, Clone)]
pub struct CriticVerdict {
    pub satisfied: bool,
    pub reason: String,
    pub next_action: String,
    pub needs_replan: bool,
    pub parse_failed: bool,
}

impl CriticVerdict {
    fn parse_error_stop(reason: &str) -> Self {
        Self {
            satisfied: true,
            reason: reason.to_string(),
            next_action: String::new(),
            needs_replan: false,
            parse_failed: true,
        }
    }
}

pub fn parse_verdict_strict(raw: &str) -> Option<CriticVerdict> {
    let data = extract_json_object(raw)?;
    let satisfied = data
        .get("satisfied")
        .and_then(|v| {
            v.as_bool().or_else(|| {
                v.as_str()
                    .map(|s| !matches!(s.trim().to_ascii_lowercase().as_str(), "false" | "0" | "no"))
            })
        })?;
    let reason = data
        .get("reason")
        .and_then(Value::as_str)
        .unwrap_or("Evaluated.")
        .to_string();
    let next_action = data
        .get("next_action")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let needs_replan = data
        .get("needs_replan")
        .and_then(|v| {
            v.as_bool().or_else(|| {
                v.as_str()
                    .map(|s| matches!(s.trim().to_ascii_lowercase().as_str(), "true" | "1" | "yes"))
            })
        })
        .unwrap_or(false);

    Some(CriticVerdict {
        satisfied,
        reason,
        next_action,
        needs_replan,
        parse_failed: false,
    })
}

/// Backward-compatible wrapper returning a parsed verdict or a marked fallback.
pub fn parse_verdict(raw: &str) -> CriticVerdict {
    parse_verdict_strict(raw)
        .unwrap_or_else(|| CriticVerdict::parse_error_stop("Critic parse failed — stopping verification."))
}

pub struct CriticAgent {
    pub temperature: f32,
    pub max_verify_turns: usize,
}

impl CriticAgent {
    pub fn new(temperature: f32, max_verify_turns: usize) -> Self {
        Self {
            temperature,
            max_verify_turns: max_verify_turns.max(1),
        }
    }

    /// Evaluate a Light Assistant Mode full-request execution report.
    /// Returns `Ok(None)` if cancelled mid-verification, or `Err(msg)` on provider failure.
    #[allow(clippy::too_many_arguments)]
    pub async fn evaluate_direct<F, Fut>(
        &self,
        provider: &dyn LlmProvider,
        user_request: &str,
        report: &ExecutionReport,
        critic_ctx: &CriticContext,
        context_window: usize,
        cancel: &CancellationToken,
        run_tool: F,
    ) -> Result<Option<CriticVerdict>, String>
    where
        F: FnMut(String, Value, ToolCall) -> Fut,
        Fut: Future<Output = Value>,
    {
        let synthetic = Subtask {
            id: 0,
            title: "Direct Request Verification".to_string(),
            scope: user_request.to_string(),
            depends_on: Vec::new(),
            status: crate::types::SubtaskStatus::Running,
        };
        self.evaluate_stream(
            provider,
            &synthetic,
            report,
            user_request,
            critic_ctx,
            context_window,
            cancel,
            run_tool,
        )
        .await
    }

    /// Evaluate a Deep Mode subtask (or Light Mode synthetic task).
    /// Returns `Ok(None)` if cancelled, or `Err(msg)` on provider error.
    #[allow(clippy::too_many_arguments)]
    pub async fn evaluate_stream<F, Fut>(
        &self,
        provider: &dyn LlmProvider,
        subtask: &Subtask,
        report: &ExecutionReport,
        original_request: &str,
        critic_ctx: &CriticContext,
        context_window: usize,
        cancel: &CancellationToken,
        mut run_tool: F,
    ) -> Result<Option<CriticVerdict>, String>
    where
        F: FnMut(String, Value, ToolCall) -> Fut,
        Fut: Future<Output = Value>,
    {
        let resp_char_budget = if context_window <= 8_192 {
            4_500
        } else if context_window <= 16_384 {
            8_000
        } else {
            12_000
        };
        let total_summary_budget = resp_char_budget + 4_000;

        let mut summary_parts = Vec::new();
        let full_transcript = report.full_assistant_transcript();
        if !full_transcript.trim().is_empty() {
            let clipped = clip_head_and_tail(&full_transcript, resp_char_budget);
            summary_parts.push(format!("ExecutorAgent response:\n{clipped}"));
        }
        if !report.tool_records.is_empty() {
            let start = report.tool_records.len().saturating_sub(12);
            let lines: Vec<String> = report.tool_records[start..]
                .iter()
                .map(|t| {
                    let err_part = if t.error.is_empty() {
                        String::new()
                    } else {
                        format!(": {}", t.error.chars().take(200).collect::<String>())
                    };
                    format!("  -> {} (ok={}){err_part}", t.name, t.ok)
                })
                .collect();
            summary_parts.push(format!("Tools executed:\n{}", lines.join("\n")));
        }
        if !report.evidence_snippets.is_empty() {
            let start = report.evidence_snippets.len().saturating_sub(12);
            let lines: Vec<String> = report.evidence_snippets[start..]
                .iter()
                .map(|e| format!("  * {e}"))
                .collect();
            summary_parts.push(format!("Tool evidence:\n{}", lines.join("\n")));
        }

        let summary_joined = if summary_parts.is_empty() {
            "(no output)".to_string()
        } else {
            clip_head_and_tail(&summary_parts.join("\n\n"), total_summary_budget)
        };

        // Combine explicit live steers + any HITL rejection messages recorded in tool_records
        let mut all_steers: Vec<String> = critic_ctx.user_steers.clone();
        for s in &report.user_steers {
            if !all_steers.contains(s) {
                all_steers.push(s.clone());
            }
        }
        for tr in &report.tool_records {
            if !tr.ok && tr.error.starts_with("Action rejected by user") {
                let note = format!("User rejected `{}`: {}", tr.name, tr.error);
                if !all_steers.contains(&note) {
                    all_steers.push(note);
                }
            }
        }
        for ev in &report.evidence_snippets {
            if ev.starts_with("ask_user ->") && !all_steers.contains(ev) {
                all_steers.push(format!("User answered ask_user: {ev}"));
            }
        }
        let steers_block = if all_steers.is_empty() {
            "(none)".to_string()
        } else {
            all_steers
                .iter()
                .map(|s| format!("- {s}"))
                .collect::<Vec<_>>()
                .join("\n")
        };

        let scope_boundary_rule = if subtask.id > 0 {
            "- **DEEP MODE SUBTASK SCOPE RULE (CRITICAL):** You are verifying ONLY **Target Task [ID]**'s `Scope` right now — NOT the entire Original User Request! Later subtasks in the plan handle the remaining steps. NEVER reject Subtask [1] because later subtasks (such as writing subsequent files, downloading later URLs, or final verification) have not run yet! Use Original User Request strictly as background context."
        } else {
            "- Evaluate against the Original User Request, Recent Conversation History, Live User Steers, and Target Task above. Ignore unrelated workspace files the user did not ask about."
        };

        let today = chrono::Local::now().format("%Y-%m-%d").to_string();
        let user_prompt = CRITIC_PROMPT
            .replace("{current_date}", &today)
            .replace("{scope_boundary_rule}", scope_boundary_rule)
            .replace(
                "{original_request}",
                if original_request.trim().is_empty() {
                    "(not specified)"
                } else {
                    original_request
                },
            )
            .replace(
                "{recent_conversation}",
                if critic_ctx.recent_conversation.trim().is_empty() {
                    "(first turn — no prior messages)"
                } else {
                    critic_ctx.recent_conversation.trim()
                },
            )
            .replace(
                "{rolling_summary}",
                if critic_ctx.rolling_summary.trim().is_empty() {
                    "(none)"
                } else {
                    critic_ctx.rolling_summary.trim()
                },
            )
            .replace("{user_steers}", &steers_block)
            .replace("{subtask_id}", &subtask.id.to_string())
            .replace("{title}", &subtask.title)
            .replace("{scope}", &subtask.scope)
            .replace("{agent_summary}", &summary_joined);

        let mut messages = vec![
            ChatMessage::system(
                "You are CriticAgent. Verify task completion objectively and reply ONLY with valid JSON.",
            ),
            ChatMessage::user(user_prompt),
        ];

        let critic_tools = tools_schema(ToolSubset::CriticReadOnly);
        let mut repaired_once = false;

        for turn in 0..(self.max_verify_turns + 1) {
            if cancel.is_cancelled() {
                return Ok(None);
            }
            let allow_tools = turn + 1 < self.max_verify_turns && !repaired_once;
            let turn_tools = if allow_tools {
                Some(critic_tools.clone())
            } else {
                None
            };

            let budget = fit_messages_to_budget(
                &messages,
                context_window,
                turn_tools.as_deref(),
                0.65,
                0.48,
                4,
                500,
            );
            messages = budget.messages;
            let max_tokens =
                compute_safe_max_tokens(budget.estimated_tokens, context_window, Some(512), 128, 256);

            let req = ChatRequest {
                messages: messages.clone(),
                tools: turn_tools,
                temperature: self.temperature,
                enable_thinking: false,
                max_tokens: Some(max_tokens),
            };

            let mut full_text = String::new();
            let mut tool_calls: Vec<ToolCall> = Vec::new();
            let mut stream = provider.chat_stream(req, cancel.clone());
            while let Some(chunk) = stream.next().await {
                if cancel.is_cancelled() {
                    return Ok(None);
                }
                match chunk {
                    ProviderChunk::Token { content } => full_text.push_str(&content),
                    ProviderChunk::ToolCall { tool_call } => tool_calls.push(tool_call),
                    ProviderChunk::Done { content, .. }
                        if full_text.is_empty() && !content.is_empty() =>
                    {
                        full_text = content;
                    }
                    ProviderChunk::Error { error } => return Err(error),
                    _ => {}
                }
            }

            if cancel.is_cancelled() {
                return Ok(None);
            }

            if !tool_calls.is_empty() && allow_tools {
                messages.push(ChatMessage::assistant_with_tools(
                    full_text.trim(),
                    tool_calls.clone(),
                ));
                for tc in tool_calls {
                    if cancel.is_cancelled() {
                        return Ok(None);
                    }
                    let args = parse_tool_call_args(&tc);
                    let name = tc.function.name.clone();
                    let res = run_tool(name.clone(), args, tc.clone()).await;
                    messages.push(ChatMessage::tool(tc.id, name, res.to_string()));
                }
                continue;
            }

            if let Some(verdict) = parse_verdict_strict(&full_text) {
                return Ok(Some(verdict));
            }

            // One terse JSON format-repair retry so small models don't silently fake satisfied=true
            if !repaired_once {
                repaired_once = true;
                messages.push(ChatMessage::assistant(full_text.trim()));
                messages.push(ChatMessage::user(
                    "Your previous output was not valid JSON. Reply ONLY with a JSON object: \
                     {\"satisfied\": true|false, \"reason\": \"...\", \"next_action\": \"...\", \"needs_replan\": false}",
                ));
                continue;
            }

            return Ok(Some(CriticVerdict::parse_error_stop(
                "Critic returned non-JSON output twice — stopping verification cleanly.",
            )));
        }

        Ok(Some(CriticVerdict::parse_error_stop(
            "Critic reached verification turn limit cleanly.",
        )))
    }
}
