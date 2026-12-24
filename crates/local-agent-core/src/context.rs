use crate::types::{ChatMessage, ContextMode, Role};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

static OBS_COUNTER: AtomicU64 = AtomicU64::new(1);

pub const EVICT_PLACEHOLDER: &str = "[Tool output evicted to stay within context window. \
Use read_file_lines or re-run the tool if you need this content again.]";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ContextProfile {
    pub mode: ContextMode,
    pub label: String,
    pub context_window: usize,
    pub max_file_bytes: usize,
    pub max_command_output_chars: usize,
    pub max_read_lines: usize,
    pub max_dir_entries: usize,
    pub memory_top_k: usize,
    pub memory_max_chars: usize,
    pub scratchpad_max_chars: usize,
    pub trigger_pct: f64,
    pub target_pct: f64,
    pub planner_max_subtasks: usize,
    pub planner_discovery_default: bool,
    pub default_max_output: usize,
}

impl ContextProfile {
    pub fn for_mode(mode: ContextMode, context_window_override: Option<usize>) -> Self {
        let mut profile = match mode {
            ContextMode::Low => Self {
                mode: ContextMode::Low,
                label: ContextMode::Low.label().to_string(),
                context_window: 16_384,
                max_file_bytes: 12_000,
                max_command_output_chars: 2_000,
                max_read_lines: 150,
                max_dir_entries: 60,
                memory_top_k: 2,
                memory_max_chars: 800,
                scratchpad_max_chars: 2_800,
                trigger_pct: 0.65,
                target_pct: 0.48,
                planner_max_subtasks: 6,
                planner_discovery_default: false,
                default_max_output: 4_096,
            },
            ContextMode::Normal => Self {
                mode: ContextMode::Normal,
                label: ContextMode::Normal.label().to_string(),
                context_window: 65_536,
                max_file_bytes: 48_000,
                max_command_output_chars: 4_000,
                max_read_lines: 300,
                max_dir_entries: 120,
                memory_top_k: 3,
                memory_max_chars: 1_200,
                scratchpad_max_chars: 6_500,
                trigger_pct: 0.75,
                target_pct: 0.55,
                planner_max_subtasks: 12,
                planner_discovery_default: true,
                default_max_output: 8_192,
            },
            ContextMode::High => Self {
                mode: ContextMode::High,
                label: ContextMode::High.label().to_string(),
                context_window: 131_072,
                max_file_bytes: 65_536,
                max_command_output_chars: 6_000,
                max_read_lines: 500,
                max_dir_entries: 200,
                memory_top_k: 4,
                memory_max_chars: 2_000,
                scratchpad_max_chars: 12_000,
                trigger_pct: 0.80,
                target_pct: 0.60,
                planner_max_subtasks: 16,
                planner_discovery_default: true,
                default_max_output: 16_384,
            },
        };

        if mode == ContextMode::High
            && let Some(cw) = context_window_override
            && cw > profile.context_window
        {
            profile.context_window = cw;
        }
        profile
    }

    pub fn infer_from_window(context_window: usize) -> Self {
        let mode = if context_window <= 24_576 {
            ContextMode::Low
        } else if context_window <= 98_304 {
            ContextMode::Normal
        } else {
            ContextMode::High
        };
        let mut p = Self::for_mode(mode, Some(context_window));
        p.context_window = context_window.max(1_024);
        p
    }
}

/// Conservative token estimate (~3 chars/token for code + JSON framing) counting both
/// message history and serialized tool definitions (+15% chat-template wrapper overhead).
pub fn estimate_request_tokens(
    messages: &[ChatMessage],
    tools: Option<&[serde_json::Value]>,
) -> usize {
    let mut total_chars: usize = 0;
    for msg in messages {
        let serialized_len = serde_json::to_string(msg).map(|s| s.len()).unwrap_or(msg.content.len());
        total_chars += serialized_len + 16;
    }
    if let Some(t) = tools
        && !t.is_empty()
    {
        let tools_len = serde_json::to_string(t).map(|s| s.len()).unwrap_or(0);
        total_chars += ((tools_len as f64) * 1.15) as usize;
    }
    total_chars.saturating_add(2).div_ceil(3).max(1)
}

/// Clamp `max_tokens` so `estimated_input_tokens + max_tokens` stays safely inside `context_window`.
pub fn compute_safe_max_tokens(
    estimated_input_tokens: usize,
    context_window: usize,
    requested_max_tokens: Option<usize>,
    min_output: usize,
    safety_margin: usize,
) -> usize {
    let ctx = context_window.max(1_024);
    let mut available = ctx.saturating_sub(estimated_input_tokens + safety_margin);
    if available < min_output {
        available = ctx.saturating_sub(estimated_input_tokens + 64).max(64);
    }
    let default_cap = (ctx / 4).clamp(512, 8_192);
    let desired = requested_max_tokens.unwrap_or(default_cap);
    desired.min(available).max(64)
}

#[derive(Debug, Clone)]
pub struct BudgetResult {
    pub messages: Vec<ChatMessage>,
    pub evicted_count: usize,
    pub estimated_tokens: usize,
}

fn compact_tool_message(msg: &ChatMessage, offload_dir: Option<&Path>) -> ChatMessage {
    let mut meta = serde_json::Map::new();
    meta.insert("ok".to_string(), serde_json::Value::Bool(true));
    meta.insert("evicted".to_string(), serde_json::Value::Bool(true));

    if let Some(dir) = offload_dir
        && std::fs::create_dir_all(dir).is_ok()
    {
        let seq = OBS_COUNTER.fetch_add(1, Ordering::Relaxed);
        let ts_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let safe_tool: String = msg
            .name
            .as_deref()
            .unwrap_or("tool")
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
            .take(24)
            .collect();
        let file_path = dir.join(format!("obs_{ts_ms}_{seq:04}_{safe_tool}.txt"));
        if std::fs::write(&file_path, msg.content.as_bytes()).is_ok() {
            meta.insert("masked".to_string(), serde_json::Value::Bool(true));
            meta.insert(
                "artifact_path".to_string(),
                serde_json::Value::String(file_path.to_string_lossy().to_string()),
            );
            meta.insert(
                "original_bytes".to_string(),
                serde_json::Value::Number((msg.content.len() as u64).into()),
            );
            meta.insert(
                "content".to_string(),
                serde_json::Value::String(format!(
                    "[Observation masked ({} bytes) and saved to {}. Use read_file_lines on artifact_path if you need details back.]",
                    msg.content.len(),
                    file_path.to_string_lossy()
                )),
            );
        } else {
            meta.insert(
                "content".to_string(),
                serde_json::Value::String(EVICT_PLACEHOLDER.to_string()),
            );
        }
    } else {
        meta.insert(
            "content".to_string(),
            serde_json::Value::String(EVICT_PLACEHOLDER.to_string()),
        );
    }

    if let Ok(serde_json::Value::Object(parsed)) = serde_json::from_str::<serde_json::Value>(&msg.content) {
        if let Some(ok_v) = parsed.get("ok") {
            meta.insert("ok".to_string(), ok_v.clone());
        }
        for key in [
            "path",
            "cmd",
            "query",
            "url",
            "total_lines",
            "total_bytes",
            "word_count",
            "total_file_words",
            "exit_code",
        ] {
            if let Some(v) = parsed.get(key) {
                meta.insert(key.to_string(), v.clone());
            }
        }
    }

    ChatMessage {
        role: Role::Tool,
        content: serde_json::Value::Object(meta).to_string(),
        tool_calls: Vec::new(),
        tool_call_id: msg.tool_call_id.clone(),
        name: msg.name.clone(),
        attachments: Vec::new(),
    }
}

fn truncate_utf8_prefix(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

fn truncate_tool_message(msg: &ChatMessage, max_chars: usize) -> ChatMessage {
    if msg.content.len() <= max_chars {
        return msg.clone();
    }

    let notice = "\n... [truncated to fit context window — use read_file_lines for specific ranges]";
    let raw_limit = max_chars.saturating_sub(notice.len()).max(200);

    let mut payload = serde_json::Map::new();
    payload.insert("ok".to_string(), serde_json::Value::Bool(true));
    payload.insert(
        "truncated_for_context".to_string(),
        serde_json::Value::Bool(true),
    );
    payload.insert(
        "content".to_string(),
        serde_json::Value::String(format!("{}{}", truncate_utf8_prefix(&msg.content, raw_limit), notice)),
    );

    if let Ok(serde_json::Value::Object(parsed)) = serde_json::from_str::<serde_json::Value>(&msg.content) {
        if let Some(ok_v) = parsed.get("ok") {
            payload.insert("ok".to_string(), ok_v.clone());
        }
        for key in ["path", "cmd", "exit_code", "total_lines", "total_bytes"] {
            if let Some(v) = parsed.get(key) {
                payload.insert(key.to_string(), v.clone());
            }
        }
        for text_key in ["content", "stdout", "stderr", "error"] {
            if let Some(serde_json::Value::String(raw_val)) = parsed.get(text_key)
                && !raw_val.trim().is_empty()
            {
                let inner_limit = max_chars.saturating_sub(notice.len() + 120).max(200);
                payload.insert(
                    "content".to_string(),
                    serde_json::Value::String(format!(
                        "{}{}",
                        truncate_utf8_prefix(raw_val, inner_limit),
                        notice
                    )),
                );
                break;
            }
        }
    }

    let mut out = msg.clone();
    out.content = serde_json::Value::Object(payload).to_string();
    out
}

/// Group messages into atomic turns so `assistant(tool_calls)` is never separated from its
/// following `tool` responses.
fn group_atomic_turns(non_system: &[ChatMessage]) -> Vec<Vec<ChatMessage>> {
    let mut groups = Vec::new();
    let mut i = 0;
    while i < non_system.len() {
        let msg = &non_system[i];
        if msg.role == Role::Assistant && !msg.tool_calls.is_empty() {
            let mut group = vec![msg.clone()];
            i += 1;
            while i < non_system.len() && non_system[i].role == Role::Tool {
                group.push(non_system[i].clone());
                i += 1;
            }
            groups.push(group);
        } else {
            groups.push(vec![msg.clone()]);
            i += 1;
        }
    }
    groups
}

/// 4-pass context budget manager ensuring messages + tools fit safely inside `context_window`.
pub fn fit_messages_to_budget(
    messages: &[ChatMessage],
    context_window: usize,
    tools: Option<&[serde_json::Value]>,
    trigger_pct: f64,
    target_pct: f64,
    keep_recent: usize,
    min_evict_chars: usize,
) -> BudgetResult {
    fit_messages_to_budget_with_offload(
        messages,
        context_window,
        tools,
        trigger_pct,
        target_pct,
        keep_recent,
        min_evict_chars,
        None,
        0,
    )
}

/// 4-pass context budget manager with optional reversible observation masking (disk offload).
#[allow(clippy::too_many_arguments)]
pub fn fit_messages_to_budget_with_offload(
    messages: &[ChatMessage],
    context_window: usize,
    tools: Option<&[serde_json::Value]>,
    trigger_pct: f64,
    target_pct: f64,
    keep_recent: usize,
    min_evict_chars: usize,
    offload_dir: Option<&Path>,
    proactive_mask_bytes: usize,
) -> BudgetResult {
    let ctx = context_window.max(1_024);
    let mut msgs = messages.to_vec();
    let mut evicted_count = 0usize;

    // Pass 0 (Reversible Observation Masking): proactively offload bulky stale tool outputs
    // outside the protected recent tail so context stays lean even before hitting trigger_pct.
    if let Some(dir) = offload_dir
        && proactive_mask_bytes > 0
        && msgs.len() > keep_recent.saturating_add(2)
    {
        let protected_tail = keep_recent.min(msgs.len().saturating_sub(1)).max(1);
        let evict_end = msgs.len().saturating_sub(protected_tail).max(1);
        for msg in msgs.iter_mut().take(evict_end).skip(1) {
            if msg.role == Role::Tool
                && msg.content.len() >= proactive_mask_bytes
                && !msg.content.contains("\"masked\":true")
                && !msg.content.contains("\"evicted\":true")
            {
                *msg = compact_tool_message(msg, Some(dir));
                evicted_count += 1;
            }
        }
    }

    let mut current_tokens = estimate_request_tokens(&msgs, tools);
    let trigger_tokens = ((ctx as f64) * trigger_pct) as usize;
    let target_tokens = ((ctx as f64) * target_pct) as usize;

    if current_tokens <= trigger_tokens {
        return BudgetResult {
            messages: msgs,
            evicted_count,
            estimated_tokens: current_tokens,
        };
    }

    // Pass 1: Evict older large tool outputs (preserving system prompt + protected tail)
    let protected_tail = keep_recent.min(msgs.len().saturating_sub(1)).max(1);
    let evict_end = msgs.len().saturating_sub(protected_tail).max(1);
    for idx in 1..evict_end {
        if current_tokens <= target_tokens {
            break;
        }
        if msgs[idx].role != Role::Tool
            || msgs[idx].content.len() <= min_evict_chars
            || msgs[idx].content.contains("\"masked\":true")
            || msgs[idx].content.contains("\"evicted\":true")
        {
            continue;
        }
        msgs[idx] = compact_tool_message(&msgs[idx], offload_dir);
        evicted_count += 1;
        current_tokens = estimate_request_tokens(&msgs, tools);
    }

    if current_tokens <= trigger_tokens {
        return BudgetResult {
            messages: msgs,
            evicted_count,
            estimated_tokens: current_tokens,
        };
    }

    // Pass 2: Also compact older tool messages inside the protected tail (except very last)
    let tail_limit = msgs.len().saturating_sub(1).max(1);
    for idx in evict_end..tail_limit {
        if current_tokens <= target_tokens {
            break;
        }
        if msgs[idx].role != Role::Tool
            || msgs[idx].content.len() <= min_evict_chars
            || msgs[idx].content.contains("\"masked\":true")
            || msgs[idx].content.contains("\"evicted\":true")
        {
            continue;
        }
        msgs[idx] = compact_tool_message(&msgs[idx], offload_dir);
        evicted_count += 1;
        current_tokens = estimate_request_tokens(&msgs, tools);
    }

    if current_tokens <= trigger_tokens {
        return BudgetResult {
            messages: msgs,
            evicted_count,
            estimated_tokens: current_tokens,
        };
    }

    // Pass 3: Drop oldest atomic turns cleanly (never deleting the active prompt when a trailing
    // internal nudge/synthesis User message is appended).
    let has_system = msgs.first().map(|m| m.role == Role::System).unwrap_or(false);
    let head: Vec<ChatMessage> = if has_system { vec![msgs[0].clone()] } else { Vec::new() };
    let body = if has_system { &msgs[1..] } else { &msgs[..] };
    let mut groups = group_atomic_turns(body);

    while groups.len() > 2 && current_tokens > target_tokens {
        let last_is_nudge = groups
            .last()
            .and_then(|g| g.first())
            .is_some_and(|m| {
                m.role == Role::User
                    && (m.content.starts_with("Please provide your ")
                        || m.content.starts_with("You have reached the tool-call limit")
                        || m.content.starts_with("Your previous response hit the output length limit"))
            });
        let non_nudge_users = groups
            .iter()
            .take(if last_is_nudge {
                groups.len().saturating_sub(1)
            } else {
                groups.len()
            })
            .filter(|g| g.first().map(|m| m.role == Role::User).unwrap_or(false))
            .count();

        if non_nudge_users > 1 {
            groups.remove(0);
            while groups.len() > 1
                && groups
                    .first()
                    .and_then(|g| g.first())
                    .map(|m| m.role != Role::User)
                    .unwrap_or(false)
            {
                groups.remove(0);
            }
        } else {
            groups.remove(1);
        }

        evicted_count += 1;
        msgs = head
            .iter()
            .cloned()
            .chain(groups.iter().flat_map(|g| g.iter().cloned()))
            .collect();
        current_tokens = estimate_request_tokens(&msgs, tools);
    }

    // Pass 4: Last-resort truncation if the newest single tool result itself pushes past 80%
    let hard_limit = ((ctx as f64) * 0.80) as usize;
    if current_tokens > hard_limit
        && let Some(last) = msgs.last_mut()
        && last.role == Role::Tool
    {
        let excess_tokens = current_tokens.saturating_sub(((ctx as f64) * 0.65) as usize);
        let allowed_chars = last.content.len().saturating_sub(excess_tokens * 3).max(600);
        *last = truncate_tool_message(last, allowed_chars);
        evicted_count += 1;
        current_tokens = estimate_request_tokens(&msgs, tools);
    }

    BudgetResult {
        messages: msgs,
        evicted_count,
        estimated_tokens: current_tokens,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::{tools_schema, ToolSubset};
    use crate::types::ToolCall;

    #[test]
    fn context_profiles_low_normal_high() {
        assert_eq!(ContextMode::parse_lossy("Low 16k"), Some(ContextMode::Low));
        assert_eq!(ContextMode::parse_lossy("Normal 64k"), Some(ContextMode::Normal));
        assert_eq!(ContextMode::parse_lossy("High 128k+"), Some(ContextMode::High));

        let low = ContextProfile::for_mode(ContextMode::Low, None);
        let normal = ContextProfile::for_mode(ContextMode::Normal, None);
        let high = ContextProfile::for_mode(ContextMode::High, Some(262_144));

        assert_eq!(low.context_window, 16_384);
        assert_eq!(low.max_file_bytes, 12_000);
        assert_eq!(low.max_read_lines, 150);

        assert_eq!(normal.context_window, 65_536);
        assert_eq!(normal.max_file_bytes, 48_000);
        assert_eq!(normal.max_read_lines, 300);

        assert_eq!(high.context_window, 262_144);
        assert_eq!(high.max_read_lines, 500);
    }

    #[test]
    fn estimate_tokens_includes_tools_overhead() {
        let msgs = vec![ChatMessage::user("hello")];
        let without = estimate_request_tokens(&msgs, None);
        let schema = tools_schema(ToolSubset::All);
        let with = estimate_request_tokens(&msgs, Some(&schema));
        assert!(with > without + 1_000);
    }

    #[test]
    fn safe_max_tokens_never_exceeds_window() {
        let m1 = compute_safe_max_tokens(4_000, 16_384, None, 256, 512);
        assert_eq!(m1, 4_096);
        assert!(4_000 + m1 <= 16_384);

        let m2 = compute_safe_max_tokens(14_500, 16_384, Some(4_096), 256, 512);
        assert!(14_500 + m2 <= 16_384);
        assert!(m2 >= 256);

        let m3 = compute_safe_max_tokens(2_000, 16_384, Some(16), 256, 512);
        assert_eq!(m3, 64);
    }

    #[test]
    fn evicts_old_tool_outputs_preserving_metadata() {
        let big = "x".repeat(18_000);
        let schema = tools_schema(ToolSubset::All);
        let msgs = vec![
            ChatMessage::system("You are an assistant."),
            ChatMessage::user("Inspect files"),
            ChatMessage::assistant_with_tools("", vec![ToolCall::function("c1", "read_file", "{}")]),
            ChatMessage::tool(
                "c1",
                "read_file",
                serde_json::json!({"ok": true, "path": "/repo/a.py", "content": big}).to_string(),
            ),
            ChatMessage::assistant_with_tools("", vec![ToolCall::function("c2", "read_file", "{}")]),
            ChatMessage::tool(
                "c2",
                "read_file",
                serde_json::json!({"ok": true, "path": "/repo/b.py", "content": big}).to_string(),
            ),
            ChatMessage::assistant("Now checking c.py"),
            ChatMessage::user("Continue"),
        ];

        let res = fit_messages_to_budget(&msgs, 16_384, Some(&schema), 0.65, 0.48, 4, 500);
        assert!(res.evicted_count >= 1);
        assert!(res.estimated_tokens < (16_384.0 * 0.65) as usize);
        assert_eq!(res.messages[0].content, "You are an assistant.");
        assert_eq!(res.messages.last().unwrap().content, "Continue");
        assert_eq!(res.messages[3].tool_call_id.as_deref(), Some("c1"));
        let parsed: serde_json::Value = serde_json::from_str(&res.messages[3].content).unwrap();
        assert_eq!(parsed["evicted"], true);
        assert_eq!(parsed["path"], "/repo/a.py");
    }

    #[test]
    fn atomic_pruning_never_orphans_tool_messages() {
        let mut msgs = vec![ChatMessage::system("sys"), ChatMessage::user("Goal")];
        for i in 0..8 {
            msgs.push(ChatMessage::assistant_with_tools(
                "thinking text ".repeat(250),
                vec![ToolCall::function(format!("tc_{i}"), "stat_file", "{}")],
            ));
            msgs.push(ChatMessage::tool(
                format!("tc_{i}"),
                "stat_file",
                r#"{"ok":true,"size_bytes":100}"#,
            ));
        }

        let res = fit_messages_to_budget(&msgs, 4_096, None, 0.65, 0.48, 4, 500);
        assert!(res.evicted_count > 0);
        for (idx, m) in res.messages.iter().enumerate() {
            if m.role == Role::Tool {
                assert!(idx > 0);
                let prev = &res.messages[idx - 1];
                let valid = (prev.role == Role::Assistant && !prev.tool_calls.is_empty())
                    || prev.role == Role::Tool;
                assert!(valid, "Orphaned tool message at index {idx}");
            }
        }
    }

    #[test]
    fn truncates_single_oversized_latest_tool() {
        let huge = "A".repeat(40_000);
        let msgs = vec![
            ChatMessage::system("sys"),
            ChatMessage::user("read huge"),
            ChatMessage::assistant_with_tools("", vec![ToolCall::function("c1", "read_file", "{}")]),
            ChatMessage::tool(
                "c1",
                "read_file",
                serde_json::json!({"ok": true, "path": "/huge.log", "content": huge}).to_string(),
            ),
        ];

        let res = fit_messages_to_budget(&msgs, 8_192, None, 0.65, 0.48, 4, 500);
        assert!(res.evicted_count >= 1);
        assert!(res.estimated_tokens <= (8_192.0 * 0.80) as usize);
        let parsed: serde_json::Value =
            serde_json::from_str(&res.messages.last().unwrap().content).unwrap();
        assert_eq!(parsed["truncated_for_context"], true);
    }
}
