use crate::agents::critic::clip_head_and_tail;
use crate::agents::planner::extract_json_object;
use crate::context::{compute_safe_max_tokens, estimate_request_tokens};
use crate::providers::{ChatRequest, LlmProvider};
use crate::types::{ChatMessage, ProviderChunk};
use futures_util::StreamExt;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

const COMPACTOR_SYSTEM_PROMPT: &str = "\
You are a concise working-memory compactor for a general-purpose AI assistant.
Merge the latest completed turn or subtask into the assistant's structured working memory so future turns remember all important facts without needing raw old transcripts.

Rules:
- Preserve exact filenames, word counts, character names, plot events, URLs, decisions, and numbers.
- Keep `rolling_summary` concise (under 1,500 chars), chronological, and factual.
- Keep `continuity_ledger` structured and up-to-date (entities, story/project state, open threads, completed milestones, under 3,000 chars).
- Add any newly stated hard user constraints/preferences to `new_pinned_facts` (short strings; do NOT repeat already-pinned facts).
- Return ONLY a valid JSON object:
{
  \"rolling_summary\": \"...\",
  \"continuity_ledger\": \"...\",
  \"new_pinned_facts\": [\"...\"]
}";

#[derive(Debug, Clone, Default)]
pub struct CompactionDelta {
    pub rolling_summary: String,
    pub continuity_ledger: String,
    pub new_pinned_facts: Vec<String>,
}

/// Heuristic deciding whether a Light Mode turn warrants running the rolling-summary compactor
/// (skips trivial short Q&A to keep local chat snappy).
pub fn should_compact_light_turn(tool_count: usize, prompt: &str, response: &str) -> bool {
    if tool_count > 0 {
        return true;
    }
    prompt.chars().count() + response.chars().count() >= 600
}

pub fn parse_compaction_delta(raw: &str) -> Option<CompactionDelta> {
    let data = extract_json_object(raw)?;
    let rolling_summary = data
        .get("rolling_summary")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_string();
    let continuity_ledger = data
        .get("continuity_ledger")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_string();
    let new_pinned_facts: Vec<String> = data
        .get("new_pinned_facts")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from)
                .collect()
        })
        .unwrap_or_default();

    if rolling_summary.is_empty() && continuity_ledger.is_empty() && new_pinned_facts.is_empty() {
        return None;
    }
    Some(CompactionDelta {
        rolling_summary,
        continuity_ledger,
        new_pinned_facts,
    })
}

pub struct ContextCompactor;

impl ContextCompactor {
    #[allow(clippy::too_many_arguments)]
    pub async fn compact_turn(
        provider: &dyn LlmProvider,
        previous_summary: &str,
        previous_ledger: &str,
        pinned_facts: &[String],
        turn_label: &str,
        user_prompt: &str,
        assistant_response: &str,
        evidence_snippets: &[String],
        context_window: usize,
        cancel: &CancellationToken,
    ) -> CompactionDelta {
        if cancel.is_cancelled() {
            return CompactionDelta::default();
        }

        let resp_budget = if context_window <= 8_192 { 3_000 } else { 6_000 };
        let prompt_clip: String = user_prompt.trim().chars().take(1_200).collect();
        let resp_clip = clip_head_and_tail(assistant_response.trim(), resp_budget);
        let ev_block = if evidence_snippets.is_empty() {
            "(no tools called)".to_string()
        } else {
            evidence_snippets
                .iter()
                .rev()
                .take(10)
                .rev()
                .map(|e| format!("- {e}"))
                .collect::<Vec<_>>()
                .join("\n")
        };
        let pinned_block = if pinned_facts.is_empty() {
            "(none)".to_string()
        } else {
            pinned_facts
                .iter()
                .map(|p| format!("- {p}"))
                .collect::<Vec<_>>()
                .join("\n")
        };

        let user_msg = format!(
            "Existing Rolling Summary:\n{}\n\n\
             Existing Continuity Ledger:\n{}\n\n\
             Existing Pinned Facts (already preserved verbatim):\n{}\n\n\
             Newly Completed {turn_label}:\n\
             Request: {prompt_clip}\n\n\
             Tool Evidence:\n{ev_block}\n\n\
             Assistant Result:\n{resp_clip}",
            if previous_summary.trim().is_empty() {
                "(none yet)"
            } else {
                previous_summary
            },
            if previous_ledger.trim().is_empty() {
                "(none yet)"
            } else {
                previous_ledger
            },
            pinned_block,
        );

        let messages = vec![
            ChatMessage::system(COMPACTOR_SYSTEM_PROMPT),
            ChatMessage::user(user_msg.clone()),
        ];
        let est_tokens = estimate_request_tokens(&messages, None);
        let safe_max = compute_safe_max_tokens(est_tokens, context_window, Some(2_048), 256, 256);

        let req = ChatRequest {
            messages,
            tools: None,
            temperature: 0.1,
            enable_thinking: false,
            max_tokens: Some(safe_max),
        };

        let mut full_text = String::new();
        let mut stream = provider.chat_stream(req, cancel.clone());
        while let Some(chunk) = stream.next().await {
            if cancel.is_cancelled() {
                return CompactionDelta::default();
            }
            match chunk {
                ProviderChunk::Token { content } => full_text.push_str(&content),
                ProviderChunk::Done { content, .. }
                    if full_text.is_empty() && !content.is_empty() =>
                {
                    full_text = content;
                }
                ProviderChunk::Error { .. } => break,
                _ => {}
            }
        }

        if let Some(delta) = parse_compaction_delta(&full_text) {
            return delta;
        }

        // One fast JSON-repair retry before falling back to deterministic summary.
        if !cancel.is_cancelled() {
            let repair_msgs = vec![
                ChatMessage::system(COMPACTOR_SYSTEM_PROMPT),
                ChatMessage::user(format!(
                    "{user_msg}\n\nIMPORTANT: Your previous output could not be parsed as JSON. \
                     Return ONLY a single compact, valid JSON object with keys \
                     \"rolling_summary\", \"continuity_ledger\", and \"new_pinned_facts\" (no markdown prose)."
                )),
            ];
            let repair_est = estimate_request_tokens(&repair_msgs, None);
            let repair_max =
                compute_safe_max_tokens(repair_est, context_window, Some(2_048), 256, 256);
            let repair_req = ChatRequest {
                messages: repair_msgs,
                tools: None,
                temperature: 0.0,
                enable_thinking: false,
                max_tokens: Some(repair_max),
            };
            let mut retry_text = String::new();
            let mut retry_stream = provider.chat_stream(repair_req, cancel.clone());
            while let Some(chunk) = retry_stream.next().await {
                if cancel.is_cancelled() {
                    return CompactionDelta::default();
                }
                match chunk {
                    ProviderChunk::Token { content } => retry_text.push_str(&content),
                    ProviderChunk::Done { content, .. }
                        if retry_text.is_empty() && !content.is_empty() =>
                    {
                        retry_text = content;
                    }
                    ProviderChunk::Error { .. } => break,
                    _ => {}
                }
            }
            if let Some(delta) = parse_compaction_delta(&retry_text) {
                return delta;
            }
        }

        // Deterministic fallback if small model fails JSON output
        let fallback_line = if !evidence_snippets.is_empty() {
            format!(
                "{turn_label}: {} ({})",
                user_prompt.trim().chars().take(120).collect::<String>(),
                evidence_snippets
                    .iter()
                    .take(3)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join("; ")
            )
        } else {
            format!(
                "{turn_label}: {} -> {}",
                user_prompt.trim().chars().take(120).collect::<String>(),
                assistant_response.trim().chars().take(200).collect::<String>()
            )
        };
        let combined = if previous_summary.trim().is_empty() {
            fallback_line
        } else {
            let mut s = format!("{}\n- {}", previous_summary.trim(), fallback_line);
            if s.chars().count() > 1_800 {
                let keep = s.chars().count().saturating_sub(1_750);
                s = s.chars().skip(keep).collect();
            }
            s
        };
        CompactionDelta {
            rolling_summary: combined,
            continuity_ledger: String::new(),
            new_pinned_facts: Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_compaction_json_and_heuristic() {
        assert!(should_compact_light_turn(1, "hi", "ok"));
        assert!(!should_compact_light_turn(0, "what is 2+2?", "4"));
        assert!(should_compact_light_turn(0, "write", &"a".repeat(650)));

        let raw = "```json\n{\"rolling_summary\":\"Wrote Scene 1 (1100 words).\",\"continuity_ledger\":\"Aria is at the dock.\",\"new_pinned_facts\":[\"First-person POV\"]}\n```";
        let delta = parse_compaction_delta(raw).expect("valid compaction delta");
        assert!(delta.rolling_summary.contains("1100 words"));
        assert!(delta.continuity_ledger.contains("Aria"));
        assert_eq!(delta.new_pinned_facts, vec!["First-person POV"]);
    }
}
