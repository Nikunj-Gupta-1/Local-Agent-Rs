use crate::agents::planner::extract_json_object;
use crate::context::{compute_safe_max_tokens, estimate_request_tokens};
use crate::providers::{ChatRequest, LlmProvider};
use crate::skills::SkillRegistry;
use crate::types::{ChatMessage, MissingSkillSuggestion, ProviderChunk, SessionOverrides, ToolGroup};
use futures_util::StreamExt;
use serde_json::Value;
use std::collections::HashSet;
use tokio_util::sync::CancellationToken;

const ROUTER_SYSTEM_PROMPT: &str = "\
You are the Deep Mode Capability Router for a general-purpose AI assistant.
Your job is to inspect the user's request (and current working-memory state), ALL available local Agent Skills (with current ON/OFF/PINNED status), and the 4 On-Demand Tool Groups, then decide the leanest, most effective set of skills and tool groups to activate right now.

Rules:
1. Activate ONLY skills that genuinely help the current/upcoming task (typically 1–5 skills; empty list is fine if none apply).
2. Always honor PINNED_ON (must stay active) and PINNED_OFF (must stay off).
3. Choose up to `max_injected` (1–2) highest-impact active skills for `inject_top_skills` (their full playbooks are auto-injected directly into context; the rest remain available via `load_skill`).
4. Activate ONLY the On-Demand Tool Groups actually needed right now (permanent core tools like read_file, edit_file, write_file, list_tree, search_in_files, run_command, web_search, load_skill, run_skill_script are ALREADY always available — do not turn on extra groups unnecessarily).
5. On `post_compaction` passes: check whether the completed subtask or upcoming work would benefit from a skill that is NOT currently installed; if so, add 1 concise entry to `missing_skill_suggestions` (otherwise leave it empty `[]`).
6. Return ONLY a valid JSON object:
{
  \"active_skills\": [\"skill-a\", \"skill-b\"],
  \"inject_top_skills\": [\"skill-a\"],
  \"active_tool_groups\": [\"api_and_diff\"],
  \"reasoning\": \"One concise sentence explaining what changed and why.\",
  \"missing_skill_suggestions\": [
    {\"suggested_name\": \"...\", \"reason\": \"...\", \"search_query\": \"...\"}
  ]
}";

#[derive(Debug, Clone, Default)]
pub struct RoutingDecision {
    pub active_skills: Vec<String>,
    pub injected_skills: Vec<String>,
    pub active_tool_groups: Vec<ToolGroup>,
    pub reasoning: String,
    pub missing_suggestions: Vec<MissingSkillSuggestion>,
}

pub fn parse_routing_decision(
    raw: &str,
    skills: &SkillRegistry,
    overrides: &SessionOverrides,
    max_injected: usize,
) -> Option<RoutingDecision> {
    let data = extract_json_object(raw)?;
    let valid_names: HashSet<String> = skills
        .list_summaries()
        .into_iter()
        .map(|s| s.name)
        .collect();

    let pinned_on: HashSet<String> = overrides.pinned_skills_on.iter().cloned().collect();
    let pinned_off: HashSet<String> = overrides.pinned_skills_off.iter().cloned().collect();

    let mut active: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    // Start with manually pinned-ON skills first
    for name in &overrides.pinned_skills_on {
        if valid_names.contains(name) && !pinned_off.contains(name) && seen.insert(name.clone()) {
            active.push(name.clone());
        }
    }

    if let Some(arr) = data.get("active_skills").and_then(Value::as_array) {
        for item in arr {
            if let Some(raw_name) = item.as_str() {
                let norm = crate::skills::sanitize_skill_name(raw_name);
                if valid_names.contains(&norm)
                    && !pinned_off.contains(&norm)
                    && seen.insert(norm.clone())
                {
                    active.push(norm);
                }
            }
        }
    }

    let cap_inject = max_injected.clamp(1, 3);
    let mut injected: Vec<String> = Vec::new();
    let mut seen_inj: HashSet<String> = HashSet::new();
    if let Some(arr) = data.get("inject_top_skills").and_then(Value::as_array) {
        for item in arr {
            if injected.len() >= cap_inject {
                break;
            }
            if let Some(raw_name) = item.as_str() {
                let norm = crate::skills::sanitize_skill_name(raw_name);
                if active.contains(&norm) && !pinned_off.contains(&norm) && seen_inj.insert(norm.clone()) {
                    injected.push(norm);
                }
            }
        }
    }
    // If Router picked active skills (or user pinned skills) but omitted inject_top_skills, auto-inject top 1.
    if injected.is_empty() && !active.is_empty() {
        for candidate in &active {
            if pinned_on.contains(candidate) || injected.is_empty() {
                if seen_inj.insert(candidate.clone()) {
                    injected.push(candidate.clone());
                }
                if injected.len() >= cap_inject {
                    break;
                }
            }
        }
    }

    // Parse active_tool_groups + apply pinned tool group overrides
    let pinned_grp_off: HashSet<ToolGroup> = overrides.pinned_tool_groups_off.iter().copied().collect();
    let mut groups: Vec<ToolGroup> = Vec::new();
    for &g in &overrides.pinned_tool_groups_on {
        if !pinned_grp_off.contains(&g) && !groups.contains(&g) {
            groups.push(g);
        }
    }
    if let Some(arr) = data.get("active_tool_groups").and_then(Value::as_array) {
        for item in arr {
            if let Some(s) = item.as_str()
                && let Some(g) = ToolGroup::parse_lossy(s)
                && !pinned_grp_off.contains(&g)
                && !groups.contains(&g)
            {
                groups.push(g);
            }
        }
    }

    let reasoning = data
        .get("reasoning")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("Updated active skills and tool groups for current task.")
        .chars()
        .take(300)
        .collect();

    let mut missing_suggestions: Vec<MissingSkillSuggestion> = Vec::new();
    if let Some(arr) = data.get("missing_skill_suggestions").and_then(Value::as_array) {
        for item in arr.iter().take(2) {
            let Some(obj) = item.as_object() else {
                continue;
            };
            let suggested_name = obj
                .get("suggested_name")
                .and_then(Value::as_str)
                .map(crate::skills::sanitize_skill_name)
                .unwrap_or_default();
            let reason = obj
                .get("reason")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("")
                .to_string();
            let search_query = obj
                .get("search_query")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from)
                .unwrap_or_else(|| format!("{suggested_name} SKILL.md"));
            if !suggested_name.is_empty()
                && !reason.is_empty()
                && !valid_names.contains(&suggested_name)
            {
                missing_suggestions.push(MissingSkillSuggestion {
                    suggested_name,
                    reason,
                    search_query,
                    dismissed: false,
                });
            }
        }
    }

    Some(RoutingDecision {
        active_skills: active,
        injected_skills: injected,
        active_tool_groups: groups,
        reasoning,
        missing_suggestions,
    })
}

pub struct CapabilityRouter;

impl CapabilityRouter {
    #[allow(clippy::too_many_arguments)]
    pub async fn route(
        provider: &dyn LlmProvider,
        phase: &str,
        user_prompt: &str,
        recent_conversation: &str,
        pending_plan: &str,
        pinned_facts: &[String],
        rolling_summary: &str,
        continuity_ledger: &str,
        recent_evidence: &[String],
        skills: &SkillRegistry,
        overrides: &SessionOverrides,
        max_injected: usize,
        context_window: usize,
        cancel: &CancellationToken,
    ) -> Option<RoutingDecision> {
        if cancel.is_cancelled() {
            return None;
        }
        let raw_catalog = skills.build_router_catalog(overrides);
        // Keep ALL installed skills visible, compacting each line's description only on tight <=16k windows
        // so 151+ skills never overflow a small context window.
        let skills_catalog = if context_window <= 16_384 && raw_catalog.chars().count() > 10_000 {
            let max_desc = if context_window <= 8_192 { 36 } else { 72 };
            raw_catalog
                .lines()
                .map(|line| {
                    if let Some((head, desc)) = line.split_once("]: ") {
                        let clipped: String = desc.chars().take(max_desc).collect();
                        format!("{head}]: {clipped}")
                    } else {
                        line.to_string()
                    }
                })
                .collect::<Vec<_>>()
                .join("\n")
        } else {
            raw_catalog
        };
        let groups_block = ToolGroup::ALL
            .iter()
            .map(|&g| {
                let status = if overrides.pinned_tool_groups_on.contains(&g) {
                    "PINNED_ON"
                } else if overrides.pinned_tool_groups_off.contains(&g) {
                    "PINNED_OFF"
                } else if overrides.active_tool_groups.contains(&g) {
                    "ON"
                } else {
                    "OFF"
                };
                format!("- {} [{}]: {}", g.as_str(), status, g.description())
            })
            .collect::<Vec<_>>()
            .join("\n");

        let ev_block = if recent_evidence.is_empty() {
            "(none yet)".to_string()
        } else {
            recent_evidence
                .iter()
                .rev()
                .take(8)
                .rev()
                .map(|e| format!("- {}", e.chars().take(180).collect::<String>()))
                .collect::<Vec<_>>()
                .join("\n")
        };

        let pinned_block = if pinned_facts.is_empty() {
            "(none)".to_string()
        } else {
            pinned_facts
                .iter()
                .take(12)
                .map(|p| format!("- {p}"))
                .collect::<Vec<_>>()
                .join("\n")
        };

        let user_msg = format!(
            "Routing Phase: {phase}\n\
             max_injected: {max_injected}\n\n\
             User Request / Current Focus:\n{}\n\n\
             Recent Conversation History (last turns — critical for short follow-ups like 'Continue'):\n{}\n\n\
             Remaining Pending Plan Subtasks:\n{}\n\n\
             Pinned Facts & Constraints:\n{pinned_block}\n\n\
             Rolling Summary:\n{}\n\n\
             Continuity Ledger:\n{}\n\n\
             Recent Tool Evidence:\n{ev_block}\n\n\
             ALL Installed Local Skills (every skill with current status):\n{}\n\n\
             On-Demand Tool Groups (core file/edit/search/shell/web/skill/scratchpad/history tools are already permanent):\n{groups_block}",
            user_prompt.trim().chars().take(1_200).collect::<String>(),
            if recent_conversation.trim().is_empty() {
                "(none yet)"
            } else {
                recent_conversation
            },
            if pending_plan.trim().is_empty() {
                "(none)"
            } else {
                pending_plan
            },
            if rolling_summary.trim().is_empty() {
                "(none yet)"
            } else {
                rolling_summary
            },
            if continuity_ledger.trim().is_empty() {
                "(none yet)"
            } else {
                continuity_ledger
            },
            if skills_catalog.is_empty() {
                "(no skills installed)"
            } else {
                &skills_catalog
            },
        );

        let messages = vec![
            ChatMessage::system(ROUTER_SYSTEM_PROMPT),
            ChatMessage::user(user_msg),
        ];
        let est_tokens = estimate_request_tokens(&messages, None);
        let safe_max = compute_safe_max_tokens(est_tokens, context_window, Some(800), 192, 256);

        let req = ChatRequest {
            messages: messages.clone(),
            tools: None,
            temperature: 0.1,
            enable_thinking: false,
            max_tokens: Some(safe_max),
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

        if let Some(decision) = parse_routing_decision(&full_text, skills, overrides, max_injected) {
            return Some(decision);
        }

        // One fast JSON-repair retry so small models (e.g. 1.7B) rarely drop routing decisions
        if !cancel.is_cancelled() {
            let mut repair_msgs = messages;
            repair_msgs.push(ChatMessage::assistant(full_text.trim()));
            repair_msgs.push(ChatMessage::user(
                "Your previous output was not valid JSON. Reply ONLY with a single JSON object: \
                 {\"active_skills\":[...],\"inject_top_skills\":[...],\"active_tool_groups\":[...],\"reasoning\":\"...\",\"missing_skill_suggestions\":[]}",
            ));
            let repair_est = estimate_request_tokens(&repair_msgs, None);
            let repair_max =
                compute_safe_max_tokens(repair_est, context_window, Some(600), 192, 256);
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
            return parse_routing_decision(&retry_text, skills, overrides, max_injected);
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::SkillsConfig;

    #[test]
    fn router_parser_enforces_pins_valid_names_and_missing_suggestions() {
        let td = tempfile::tempdir().unwrap();
        crate::skills::seed_builtin_skills(td.path());
        let reg = SkillRegistry::discover(td.path(), None, &SkillsConfig::default());

        let overrides = SessionOverrides {
            pinned_skills_on: vec!["windows-terminal".to_string()],
            pinned_skills_off: vec!["skill-creator".to_string()],
            pinned_tool_groups_on: vec![ToolGroup::ApiAndDiff],
            pinned_tool_groups_off: vec![ToolGroup::DocumentsAndOs],
            ..Default::default()
        };

        let raw = r#"```json
        {
          "active_skills": ["deep-researcher", "skill-creator", "nonexistent-skill"],
          "inject_top_skills": ["deep-researcher", "windows-terminal", "long-form-writer"],
          "active_tool_groups": ["background_processes", "documents_and_os"],
          "reasoning": "Activated research and background server tools.",
          "missing_skill_suggestions": [
            {"suggested_name": "roblox-luau", "reason": "Need Roblox Luau patterns", "search_query": "roblox luau SKILL.md"}
          ]
        }
        ```"#;

        let dec = parse_routing_decision(raw, &reg, &overrides, 2).expect("valid decision");
        assert!(dec.active_skills.contains(&"windows-terminal".to_string()));
        assert!(dec.active_skills.contains(&"deep-researcher".to_string()));
        assert!(!dec.active_skills.contains(&"skill-creator".to_string()));
        assert!(!dec.active_skills.contains(&"nonexistent-skill".to_string()));
        assert_eq!(dec.injected_skills.len(), 2);
        assert!(dec.active_tool_groups.contains(&ToolGroup::ApiAndDiff));
        assert!(dec.active_tool_groups.contains(&ToolGroup::BackgroundProcesses));
        assert!(!dec.active_tool_groups.contains(&ToolGroup::DocumentsAndOs));
        assert_eq!(dec.missing_suggestions.len(), 1);
        assert_eq!(dec.missing_suggestions[0].suggested_name, "roblox-luau");
    }
}
