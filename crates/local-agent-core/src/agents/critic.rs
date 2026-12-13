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
You are CriticAgent in a multi-agent system (reviewing ExecutorAgent's work for PlannerAgent).
Judge whether ExecutorAgent genuinely satisfied the assigned sub-task based on observed evidence.

Original User Request:
{original_request}

Current Sub-Task:
  ID: {subtask_id}
  Title: {title}
  Scope: {scope}

ExecutorAgent Output & Observed Tool Evidence:
---
{agent_summary}
---

Verification rules:
- You have read-only inspection tools (stat_file, read_file, read_file_lines, list_dir, search_in_files) to check created/edited files if needed.
- Mark satisfied=false if a required tool failed without recovery, an output file was not actually created/verified, or the response contradicts observed data.
- Set needs_replan=true ONLY if the subtask itself is blocked by wrong assumptions, missing prerequisites, or changed requirements that require PlannerAgent to revise remaining steps.
- Otherwise, if a targeted retry can fix the issue, set needs_replan=false and provide a concrete `next_action`.

Reply with ONLY a valid JSON object:
{
  \"satisfied\": true | false,
  \"reason\": \"one concise sentence grounded in tool/file evidence\",
  \"next_action\": \"specific instruction for ExecutorAgent retry or PlannerAgent replan (empty if satisfied)\",
  \"needs_replan\": false
}";

#[derive(Debug, Clone)]
pub struct CriticVerdict {
    pub satisfied: bool,
    pub reason: String,
    pub next_action: String,
    pub needs_replan: bool,
}

impl CriticVerdict {
    fn fallback(reason: &str) -> Self {
        Self {
            satisfied: true,
            reason: reason.to_string(),
            next_action: String::new(),
            needs_replan: false,
        }
    }
}

pub fn parse_verdict(raw: &str) -> CriticVerdict {
    let Some(data) = extract_json_object(raw) else {
        return CriticVerdict::fallback("Critic parse skipped — assuming done.");
    };
    let satisfied = data
        .get("satisfied")
        .and_then(|v| {
            v.as_bool().or_else(|| {
                v.as_str()
                    .map(|s| !matches!(s.trim().to_ascii_lowercase().as_str(), "false" | "0" | "no"))
            })
        })
        .unwrap_or(true);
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

    CriticVerdict {
        satisfied,
        reason,
        next_action,
        needs_replan,
    }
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

    #[allow(clippy::too_many_arguments)]
    pub async fn evaluate_stream<F, Fut>(
        &self,
        provider: &dyn LlmProvider,
        subtask: &Subtask,
        report: &ExecutionReport,
        original_request: &str,
        context_window: usize,
        cancel: &CancellationToken,
        mut run_tool: F,
    ) -> CriticVerdict
    where
        F: FnMut(String, Value, ToolCall) -> Fut,
        Fut: Future<Output = Value>,
    {
        let mut summary_parts = Vec::new();
        if !report.last_response.trim().is_empty() {
            let clipped: String = report.last_response.chars().take(1_000).collect();
            summary_parts.push(format!("ExecutorAgent response:\n{clipped}"));
        }
        if !report.tool_records.is_empty() {
            let start = report.tool_records.len().saturating_sub(6);
            let lines: Vec<String> = report.tool_records[start..]
                .iter()
                .map(|t| {
                    let err_part = if t.error.is_empty() {
                        String::new()
                    } else {
                        format!(": {}", t.error.chars().take(120).collect::<String>())
                    };
                    format!("  -> {} (ok={}){err_part}", t.name, t.ok)
                })
                .collect();
            summary_parts.push(format!("Tools executed:\n{}", lines.join("\n")));
        }
        if !report.evidence_snippets.is_empty() {
            let start = report.evidence_snippets.len().saturating_sub(6);
            let lines: Vec<String> = report.evidence_snippets[start..]
                .iter()
                .map(|e| format!("  * {e}"))
                .collect();
            summary_parts.push(format!("Tool evidence:\n{}", lines.join("\n")));
        }

        let summary_joined = if summary_parts.is_empty() {
            "(no output)".to_string()
        } else {
            summary_parts.join("\n\n").chars().take(2_500).collect()
        };

        let user_prompt = CRITIC_PROMPT
            .replace(
                "{original_request}",
                if original_request.trim().is_empty() {
                    "(not specified)"
                } else {
                    original_request
                },
            )
            .replace("{subtask_id}", &subtask.id.to_string())
            .replace("{title}", &subtask.title)
            .replace("{scope}", &subtask.scope)
            .replace("{agent_summary}", &summary_joined);

        let mut messages = vec![
            ChatMessage::system(
                "You are CriticAgent. Verify subtask completion objectively and reply only with JSON.",
            ),
            ChatMessage::user(user_prompt),
        ];

        let critic_tools = tools_schema(ToolSubset::CriticReadOnly);

        for turn in 0..self.max_verify_turns {
            if cancel.is_cancelled() {
                return CriticVerdict::fallback("Verification cancelled.");
            }
            let turn_tools = if turn + 1 < self.max_verify_turns {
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
                match chunk {
                    ProviderChunk::Token { content } => full_text.push_str(&content),
                    ProviderChunk::ToolCall { tool_call } => tool_calls.push(tool_call),
                    ProviderChunk::Done { content, .. }
                        if full_text.is_empty() && !content.is_empty() =>
                    {
                        full_text = content;
                    }
                    _ => {}
                }
            }

            if !tool_calls.is_empty() && turn + 1 < self.max_verify_turns {
                messages.push(ChatMessage::assistant_with_tools(
                    full_text.trim(),
                    tool_calls.clone(),
                ));
                for tc in tool_calls {
                    if cancel.is_cancelled() {
                        return CriticVerdict::fallback("Verification cancelled.");
                    }
                    let args = parse_tool_call_args(&tc);
                    let name = tc.function.name.clone();
                    let res = run_tool(name.clone(), args, tc.clone()).await;
                    messages.push(ChatMessage::tool(tc.id, name, res.to_string()));
                }
                continue;
            }

            return parse_verdict(&full_text);
        }

        CriticVerdict::fallback("Critic completed.")
    }
}
