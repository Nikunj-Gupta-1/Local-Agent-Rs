use crate::context::{compute_safe_max_tokens, fit_messages_to_budget};
use crate::providers::{ChatRequest, LlmProvider};
use crate::tools::{parse_tool_call_args, tools_schema_for, ToolSubset};
use crate::types::{AgentEvent, ChatMessage, ProviderChunk, Subtask, SubtaskStatus, ToolCall};
use futures_util::StreamExt;
use regex::Regex;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::sync::LazyLock;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

static THINK_BLOCK_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)<think>.*?</think>").expect("valid think regex"));

const PLANNER_SYSTEM_PROMPT: &str = "\
You are the PlannerAgent in a general-purpose multi-agent assistant (working alongside ExecutorAgent and CriticAgent).
You plan ANY complex task: long-form creative/non-fiction writing, web research reports, document analysis, personal/project planning, automation, or software tasks.

Guidelines:
- You have read-only discovery tools (list_dir, list_tree, find_similar_files, search_in_files, stat_file, read_file, read_scratchpad, read_history, recall_memory, ask_user, and when enabled: web_search, load_skill, search_skills).
- Only call tools if critical workspace/web details are missing; otherwise output the JSON plan directly.
- If the request is genuinely missing mandatory user choices, call ask_user BEFORE locking in the plan.
- Break requests into 1–{max_subtasks} atomic, self-contained subtasks with explicit `depends_on` IDs (strictly acyclic DAG).
- For LONG-FORM WRITING (e.g., 2,000+ word chapters, stories, reports): NEVER cram the whole piece into one subtask! Decompose into: (1) Outline beats & pin constraints in scratchpad, (2..N-1) Write individual scenes/sections (~800–1,200 words each) incrementally via `write_file(..., append=true)` and update `continuity_ledger` in scratchpad after each section, (N) Final word-count (`stat_file`) & continuity verification.
- For WEB RESEARCH: Decompose into (1) `web_search` discovery, (2) targeted `fetch_url(url, focus_query)` on top authoritative sources, (3) synthesize cited final deliverable.
- Include exact verified file paths in subtask `scope` (never invent unverified paths).
- Return ONLY a valid JSON object:
{
  \"complexity\": \"small|medium|large\",
  \"reasoning\": \"one concise sentence explaining complexity and dependency structure\",
  \"subtasks\": [
    {\"id\": 1, \"title\": \"...\", \"scope\": \"...\", \"depends_on\": []},
    {\"id\": 2, \"title\": \"...\", \"scope\": \"...\", \"depends_on\": [1]}
  ]
}";

const REPLAN_PROMPT: &str = "\
You are the PlannerAgent performing DYNAMIC REPLANNING because execution encountered feedback, a failure, or changed user requirements.

Original Request:
{request}

Workspace Snapshot:
{workspace_snapshot}

Completed Subtasks (DO NOT repeat these):
{completed_summary}

Existing Remaining Pending Subtasks (PRESERVE any non-superseded pending tasks unless the feedback explicitly cancels or replaces them!):
{remaining_pending_summary}

Failed / Blocked Subtask or Trigger:
{trigger_context}

CriticAgent / User Feedback:
{feedback}

Recent Agent Collaboration Messages:
{bus_log}

Scratchpad State:
{scratchpad_context}

Revise ONLY the remaining/next subtasks needed to achieve the updated goal safely.
Keep valid later pending tasks (e.g., Docker/infrastructure, README updates, verification) in your revised plan unless explicitly dropped by the user.
Use new sequential IDs starting at {next_id}, setting `depends_on` only to remaining IDs (or `[]` if ready immediately).
Return ONLY a valid JSON object:
{
  \"complexity\": \"small|medium|large\",
  \"reasoning\": \"one sentence explaining how the plan adapted to the feedback/failure\",
  \"subtasks\": [
    {\"id\": {next_id}, \"title\": \"...\", \"scope\": \"...\", \"depends_on\": []}
  ]
}";

#[derive(Debug, Clone)]
pub struct PlanResult {
    pub complexity: String,
    pub reasoning: String,
    pub subtasks: Vec<Subtask>,
}

/// Extract the outermost balanced `{ ... }` JSON object from raw model output,
/// resilient to `<think>` traces, prose wrappers, and markdown code fences.
pub fn extract_json_object(raw: &str) -> Option<Value> {
    let stripped = THINK_BLOCK_RE.replace_all(raw, "");
    let cleaned = stripped
        .trim()
        .trim_start_matches("```json")
        .trim_start_matches("```")
        .trim_end_matches("```")
        .trim();

    if let Ok(v) = serde_json::from_str::<Value>(cleaned)
        && v.is_object()
    {
        return Some(v);
    }

    // Scan balanced braces outside string literals
    let mut start_idx: Option<usize> = None;
    let mut depth = 0usize;
    let mut in_str = false;
    let mut escape = false;

    for (idx, ch) in cleaned.char_indices() {
        if escape {
            escape = false;
            continue;
        }
        if in_str {
            if ch == '\\' {
                escape = true;
            } else if ch == '"' {
                in_str = false;
            }
            continue;
        }
        match ch {
            '"' => in_str = true,
            '{' => {
                if depth == 0 {
                    start_idx = Some(idx);
                }
                depth += 1;
            }
            '}' if depth > 0 => {
                depth -= 1;
                if depth == 0
                    && let Some(s) = start_idx
                {
                    let slice = &cleaned[s..=idx];
                    if let Ok(v) = serde_json::from_str::<Value>(slice)
                        && v.is_object()
                    {
                        return Some(v);
                    }
                    // Simple trailing-comma cleanup
                    let repaired = slice.replace(",}", "}").replace(",]", "]");
                    if let Ok(v) = serde_json::from_str::<Value>(&repaired)
                        && v.is_object()
                    {
                        return Some(v);
                    }
                }
            }
            _ => {}
        }
    }
    None
}

pub fn extract_json_plan(raw: &str) -> Option<PlanResult> {
    let data = extract_json_object(raw)?;
    let arr = data.get("subtasks")?.as_array()?;
    if arr.is_empty() {
        return None;
    }

    let mut subtasks = Vec::new();
    let mut seen_ids = HashSet::new();
    for (idx, item) in arr.iter().enumerate() {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let mut sid = obj
            .get("id")
            .and_then(|v| {
                v.as_u64()
                    .map(|n| n as usize)
                    .or_else(|| v.as_str().and_then(|s| s.trim().parse::<usize>().ok()))
            })
            .unwrap_or(idx + 1);
        while !seen_ids.insert(sid) {
            sid += 1;
        }
        let title = obj
            .get("title")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
            .unwrap_or_else(|| format!("Subtask {sid}"));
        let scope = obj
            .get("scope")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
            .unwrap_or_else(|| title.clone());
        let deps: Vec<usize> = obj
            .get("depends_on")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|d| {
                d.as_u64()
                    .map(|n| n as usize)
                    .or_else(|| d.as_str().and_then(|s| s.trim().parse::<usize>().ok()))
            })
            .filter(|&d| d != sid)
            .collect();

        subtasks.push(Subtask {
            id: sid,
            title,
            scope,
            depends_on: deps,
            status: SubtaskStatus::Pending,
        });
    }

    if subtasks.is_empty() {
        return None;
    }

    // Prune references to non-existent subtask IDs and break any circular dependency cycles.
    let valid_ids: HashSet<usize> = subtasks.iter().map(|s| s.id).collect();
    for st in &mut subtasks {
        st.depends_on.retain(|d| valid_ids.contains(d) && *d != st.id);
    }
    break_dependency_cycles(&mut subtasks);

    let complexity = data
        .get("complexity")
        .and_then(Value::as_str)
        .unwrap_or("medium")
        .to_string();
    let reasoning = data
        .get("reasoning")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();

    Some(PlanResult {
        complexity,
        reasoning,
        subtasks,
    })
}

/// Remove back-edges from `depends_on` using DFS coloring so circular small-model DAGs never deadlock.
fn break_dependency_cycles(subtasks: &mut [Subtask]) {
    let id_to_idx: HashMap<usize, usize> = subtasks
        .iter()
        .enumerate()
        .map(|(i, s)| (s.id, i))
        .collect();
    let mut state = vec![0u8; subtasks.len()]; // 0 = unvisited, 1 = visiting, 2 = done

    fn dfs(
        u: usize,
        subtasks: &mut [Subtask],
        id_to_idx: &HashMap<usize, usize>,
        state: &mut [u8],
    ) {
        state[u] = 1;
        let deps = subtasks[u].depends_on.clone();
        let mut kept = Vec::with_capacity(deps.len());
        for d in deps {
            if let Some(&v) = id_to_idx.get(&d) {
                if state[v] == 1 {
                    // Back-edge creates a cycle — drop it cleanly
                    continue;
                }
                if state[v] == 0 {
                    dfs(v, subtasks, id_to_idx, state);
                }
                kept.push(d);
            }
        }
        subtasks[u].depends_on = kept;
        state[u] = 2;
    }

    for i in 0..subtasks.len() {
        if state[i] == 0 {
            dfs(i, subtasks, &id_to_idx, &mut state);
        }
    }
}

pub struct PlannerAgent {
    pub max_subtasks: usize,
    pub max_discovery_turns: usize,
}

impl PlannerAgent {
    pub fn new(max_subtasks: usize, max_discovery_turns: usize) -> Self {
        Self {
            max_subtasks,
            max_discovery_turns,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn plan_stream<F, Fut>(
        &self,
        provider: &dyn LlmProvider,
        user_request: &str,
        workspace_snapshot: &str,
        scratchpad_context: &str,
        memory_context: &str,
        injected_skills_block: &str,
        enable_discovery_tools: bool,
        web_enabled: bool,
        skills_enabled: bool,
        context_window: usize,
        event_tx: &mpsc::UnboundedSender<AgentEvent>,
        cancel: &CancellationToken,
        mut run_tool: F,
    ) -> Option<PlanResult>
    where
        F: FnMut(String, Value, ToolCall) -> Fut,
        Fut: Future<Output = Value>,
    {
        let effective_max = if context_window <= 16_384 {
            self.max_subtasks.min(6)
        } else {
            self.max_subtasks
        };
        let mut sys_msg = PLANNER_SYSTEM_PROMPT.replace("{max_subtasks}", &effective_max.to_string());
        if context_window <= 16_384 {
            sys_msg.push_str(&format!(
                "\nContext constraint: Target model has a tight {context_window}-token window. \
                 Keep each subtask small, focused, and easy to verify."
            ));
        }

        let mut user_parts = vec![
            format!("User Request:\n{user_request}"),
            format!("Top-Level Workspace Snapshot:\n{workspace_snapshot}"),
            format!(
                "Current Working Memory / Scratchpad:\n{}",
                if scratchpad_context.trim().is_empty() {
                    "(nothing done yet)"
                } else {
                    scratchpad_context
                }
            ),
        ];
        if !injected_skills_block.trim().is_empty() {
            user_parts.push(injected_skills_block.trim().to_string());
        }
        if !memory_context.trim().is_empty() {
            user_parts.push(format!("Recalled Long-Term Memory:\n{memory_context}"));
        }

        let mut messages = vec![
            ChatMessage::system(sys_msg),
            ChatMessage::user(user_parts.join("\n\n")),
        ];

        let planner_tools = if enable_discovery_tools {
            Some(tools_schema_for(
                ToolSubset::PlannerReadOnly,
                web_enabled,
                skills_enabled,
            ))
        } else {
            None
        };
        let turns = if planner_tools.is_some() {
            self.max_discovery_turns.max(1)
        } else {
            1
        };

        for turn in 0..turns {
            if cancel.is_cancelled() {
                return None;
            }
            let turn_tools = if turn + 1 < turns {
                planner_tools.clone()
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
                compute_safe_max_tokens(budget.estimated_tokens, context_window, Some(1_500), 256, 512);

            let req = ChatRequest {
                messages: messages.clone(),
                tools: turn_tools,
                temperature: 0.2,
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
                    ProviderChunk::Done { content, .. } => {
                        if full_text.is_empty() && !content.is_empty() {
                            full_text = content;
                        }
                    }
                    ProviderChunk::Error { error } => {
                        let _ = event_tx.send(AgentEvent::Status {
                            message: format!("PlannerAgent fallback: {error}"),
                        });
                        return None;
                    }
                    _ => {}
                }
            }

            if !tool_calls.is_empty() && turn + 1 < turns {
                messages.push(ChatMessage::assistant_with_tools(
                    full_text.trim(),
                    tool_calls.clone(),
                ));
                for tc in tool_calls {
                    if cancel.is_cancelled() {
                        return None;
                    }
                    let args = parse_tool_call_args(&tc);
                    let name = tc.function.name.clone();
                    let result = run_tool(name.clone(), args, tc.clone()).await;
                    messages.push(ChatMessage::tool(tc.id, name, result.to_string()));
                }
                continue;
            }

            if let Some(plan) = extract_json_plan(&full_text) {
                return Some(plan);
            }

            // If final turn produced non-JSON prose (common on small 1.7B models), do one fast JSON-repair retry.
            if turn + 1 >= turns && !cancel.is_cancelled() {
                messages.push(ChatMessage::assistant(full_text.trim()));
                messages.push(ChatMessage::user(
                    "Your previous output could not be parsed as a valid JSON plan. \
                     Return ONLY a valid JSON object matching {\"complexity\":\"small|medium|large\",\"reasoning\":\"...\",\"subtasks\":[{\"id\":1,\"title\":\"...\",\"scope\":\"...\",\"depends_on\":[]}]} with no markdown prose.",
                ));
                let repair_budget = fit_messages_to_budget(
                    &messages,
                    context_window,
                    None,
                    0.65,
                    0.48,
                    4,
                    500,
                );
                let repair_max = compute_safe_max_tokens(
                    repair_budget.estimated_tokens,
                    context_window,
                    Some(1_500),
                    256,
                    512,
                );
                let repair_req = ChatRequest {
                    messages: repair_budget.messages,
                    tools: None,
                    temperature: 0.0,
                    enable_thinking: false,
                    max_tokens: Some(repair_max),
                };
                let mut retry_text = String::new();
                let mut retry_stream = provider.chat_stream(repair_req, cancel.clone());
                while let Some(chunk) = retry_stream.next().await {
                    if cancel.is_cancelled() {
                        return None;
                    }
                    match chunk {
                        ProviderChunk::Token { content } => retry_text.push_str(&content),
                        ProviderChunk::Done { content, .. }
                            if retry_text.is_empty() && !content.is_empty() =>
                        {
                            retry_text = content;
                        }
                        ProviderChunk::Error { .. } => return None,
                        _ => {}
                    }
                }
                if let Some(plan) = extract_json_plan(&retry_text) {
                    return Some(plan);
                }
            }
        }

        None
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn replan(
        &self,
        provider: &dyn LlmProvider,
        user_request: &str,
        workspace_snapshot: &str,
        completed_subtasks: &[Subtask],
        remaining_pending: &[Subtask],
        trigger_context: &str,
        feedback: &str,
        bus_log: &str,
        scratchpad_context: &str,
        next_id: usize,
        context_window: usize,
        cancel: &CancellationToken,
    ) -> Option<PlanResult> {
        let completed_summary = if completed_subtasks.is_empty() {
            "(none yet)".to_string()
        } else {
            completed_subtasks
                .iter()
                .map(|st| format!("- [{}] {}", st.id, st.title))
                .collect::<Vec<_>>()
                .join("\n")
        };
        let remaining_pending_summary = if remaining_pending.is_empty() {
            "(none)".to_string()
        } else {
            remaining_pending
                .iter()
                .map(|st| format!("- [{}] {}: {}", st.id, st.title, st.scope.chars().take(180).collect::<String>()))
                .collect::<Vec<_>>()
                .join("\n")
        };

        let prompt = REPLAN_PROMPT
            .replace("{request}", user_request)
            .replace("{workspace_snapshot}", workspace_snapshot)
            .replace("{completed_summary}", &completed_summary)
            .replace("{remaining_pending_summary}", &remaining_pending_summary)
            .replace("{trigger_context}", trigger_context)
            .replace("{feedback}", feedback)
            .replace(
                "{bus_log}",
                if bus_log.trim().is_empty() { "(none)" } else { bus_log },
            )
            .replace(
                "{scratchpad_context}",
                if scratchpad_context.trim().is_empty() {
                    "(none)"
                } else {
                    scratchpad_context
                },
            )
            .replace("{next_id}", &next_id.to_string());

        let mut messages = vec![
            ChatMessage::system(
                "You are PlannerAgent. Reply ONLY with the revised JSON plan.",
            ),
            ChatMessage::user(prompt),
        ];
        let budget = fit_messages_to_budget(&messages, context_window, None, 0.70, 0.55, 2, 500);
        messages = budget.messages;
        let max_tokens =
            compute_safe_max_tokens(budget.estimated_tokens, context_window, Some(1_500), 256, 512);

        let req = ChatRequest {
            messages: messages.clone(),
            tools: None,
            temperature: 0.2,
            enable_thinking: false,
            max_tokens: Some(max_tokens),
        };

        let mut full_text = String::new();
        let mut stream = provider.chat_stream(req, cancel.clone());
        while let Some(chunk) = stream.next().await {
            if cancel.is_cancelled() {
                return None;
            }
            match chunk {
                ProviderChunk::Token { content } => full_text.push_str(&content),
                ProviderChunk::Done { content, .. }
                    if full_text.is_empty() && !content.is_empty() =>
                {
                    full_text = content;
                }
                ProviderChunk::Error { .. } => return None,
                _ => {}
            }
        }
        if let Some(plan) = extract_json_plan(&full_text) {
            return Some(plan);
        }

        // One fast JSON-repair retry for small models
        if !cancel.is_cancelled() {
            messages.push(ChatMessage::assistant(full_text.trim()));
            messages.push(ChatMessage::user(format!(
                "Your previous output could not be parsed as JSON. Reply ONLY with a valid JSON object \
                 containing \"complexity\", \"reasoning\", and \"subtasks\" (sequential IDs starting at {next_id})."
            )));
            let repair_budget =
                fit_messages_to_budget(&messages, context_window, None, 0.70, 0.55, 2, 500);
            let repair_max = compute_safe_max_tokens(
                repair_budget.estimated_tokens,
                context_window,
                Some(1_500),
                256,
                512,
            );
            let repair_req = ChatRequest {
                messages: repair_budget.messages,
                tools: None,
                temperature: 0.0,
                enable_thinking: false,
                max_tokens: Some(repair_max),
            };
            let mut retry_text = String::new();
            let mut retry_stream = provider.chat_stream(repair_req, cancel.clone());
            while let Some(chunk) = retry_stream.next().await {
                if cancel.is_cancelled() {
                    return None;
                }
                match chunk {
                    ProviderChunk::Token { content } => retry_text.push_str(&content),
                    ProviderChunk::Done { content, .. }
                        if retry_text.is_empty() && !content.is_empty() =>
                    {
                        retry_text = content;
                    }
                    ProviderChunk::Error { .. } => return None,
                    _ => {}
                }
            }
            return extract_json_plan(&retry_text);
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_plan_from_fenced_and_thought_wrapped_small_model_output() {
        let raw = "<think>planning...</think>\nHere is the plan:\n```json\n{\
            \"complexity\": \"medium\",\
            \"reasoning\": \"Step 2 depends on 1\",\
            \"subtasks\": [\
                {\"id\": \"1\", \"title\": \"Inspect\", \"scope\": \"Read files\", \"depends_on\": [99, 1]},\
                {\"id\": 2, \"title\": \"Write\", \"scope\": \"Create module\", \"depends_on\": [\"1\"],}\
            ]\
        }\n```";
        let plan = extract_json_plan(raw).expect("valid plan");
        assert_eq!(plan.complexity, "medium");
        assert_eq!(plan.subtasks.len(), 2);
        assert!(plan.subtasks[0].depends_on.is_empty(), "self/unknown deps pruned");
        assert_eq!(plan.subtasks[1].depends_on, vec![1]);
    }
}
