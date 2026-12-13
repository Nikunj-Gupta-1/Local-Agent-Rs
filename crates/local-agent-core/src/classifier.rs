use crate::types::{ClassifierMode, RouteKind};
use regex::{RegexSet, RegexSetBuilder};
use std::sync::LazyLock;

const PLAN_PATTERNS: &[&str] = &[
    r"\b(refactor|rewrite\s+entire|redesign|migrate)\b",
    r"\b(build|implement|create|scaffold)\b.*?\b(app|application|feature|system|service|module|pipeline|project|database)\b",
    r"\b(find\s+and\s+fix|debug\s+and\s+fix|resolve\s+all)\b",
    r"\b(step\s+by\s+step|in\s+stages|phases)\b",
];

const WORKSPACE_MULTI_FILE_PATTERNS: &[&str] = &[
    r"\b(all\s+(the\s+)?files|files\s+in\s+(this|the)\s+(workspace|folder|dir|directory|project|repo))\b",
    r"\b(entire\s+(workspace|project|repo|codebase)|across\s+(all\s+)?files)\b",
];

const DIRECT_PATTERNS: &[&str] = &[
    // Pure greetings & chit-chat (never swallow follow-up workspace tasks)
    r"^(hi|hello|hey|greetings|good\s+(morning|afternoon|evening)|yo|sup)[\s!.,?]*$",
    r"^(who\s+are\s+you|what\s+can\s+you\s+do|how\s+are\s+you|what\s+is\s+your\s+name)[\s!.,?]*$",
    r"^(thanks|thank\s+you|ok|okay|bye|goodbye|see\s+ya)[\s!.,?]*$",
    // Direct knowledge, math, explanations, Q&A
    r"^(what\s+is|what\s+are|define|explain|tell\s+me|describe|how\s+to|how\s+can\s+i)\b",
    r"^(why\s+is|why\s+does|how\s+does|how\s+do\s+i)\b",
    r"^(difference\s+between|compare|contrast|summarize|translate|rewrite|format)\b",
    r"^(write\s+a\s+(poem|story|email|message|haiku|joke))\b",
    r".*\b(multiply|matrices|matrix|calculate|compute|solve|equation|formula)\b.*",
];

static PLAN_SET: LazyLock<RegexSet> = LazyLock::new(|| {
    RegexSetBuilder::new(PLAN_PATTERNS)
        .case_insensitive(true)
        .build()
        .expect("valid PLAN_PATTERNS")
});

static WORKSPACE_MULTI_SET: LazyLock<RegexSet> = LazyLock::new(|| {
    RegexSetBuilder::new(WORKSPACE_MULTI_FILE_PATTERNS)
        .case_insensitive(true)
        .build()
        .expect("valid WORKSPACE_MULTI_FILE_PATTERNS")
});

static DIRECT_SET: LazyLock<RegexSet> = LazyLock::new(|| {
    RegexSetBuilder::new(DIRECT_PATTERNS)
        .case_insensitive(true)
        .build()
        .expect("valid DIRECT_PATTERNS")
});

pub const CLASSIFIER_PROMPT_TEMPLATE: &str = "\
Analyze this user prompt for an AI agent:\n\
\"{prompt}\"\n\n\
Does this request require multi-step project planning, task decomposition, and code editing (PLAN),\n\
or is it a direct conversational question, math explanation, or single answer (DIRECT)?\n\n\
Reply with ONLY ONE word: PLAN or DIRECT.";

#[derive(Debug, Clone)]
pub struct PromptClassifier {
    pub mode: ClassifierMode,
}

impl PromptClassifier {
    pub fn new(mode: ClassifierMode) -> Self {
        Self { mode }
    }

    /// Instant sub-millisecond Tier-1 classification. Returns `None` when Tier-2 LLM
    /// classification should decide (e.g., ambiguous or multi-file workspace prompts).
    pub fn classify_tier1(&self, prompt: &str) -> Option<(RouteKind, String)> {
        let p = prompt.trim();

        match self.mode {
            ClassifierMode::AlwaysPlan => {
                return Some((RouteKind::Plan, "Forced by configuration: always_plan".into()));
            }
            ClassifierMode::DirectOnly => {
                return Some((RouteKind::Direct, "Forced by configuration: direct_only".into()));
            }
            ClassifierMode::Auto => {}
        }

        if let Some(idx) = PLAN_SET.matches(p).into_iter().next() {
            return Some((
                RouteKind::Plan,
                format!("Multi-step engineering task matched pattern: '{}'", PLAN_PATTERNS[idx]),
            ));
        }

        let is_workspace_multi = WORKSPACE_MULTI_SET.is_match(p);
        if !is_workspace_multi
            && let Some(idx) = DIRECT_SET.matches(p).into_iter().next()
        {
            return Some((
                RouteKind::Direct,
                format!("Direct query matched pattern: '{}'", DIRECT_PATTERNS[idx]),
            ));
        }

        let low = p.to_ascii_lowercase();
        let has_action_verb = ["fix", "build", "create", "test", "run", "edit", "write"]
            .iter()
            .any(|kw| low.contains(kw));
        if p.len() < 35 && !has_action_verb && !is_workspace_multi {
            return Some((RouteKind::Direct, "Short conversational prompt".into()));
        }

        None
    }

    /// Offline classification falling back to DIRECT when no LLM provider is invoked.
    pub fn classify_offline(&self, prompt: &str) -> (RouteKind, String) {
        self.classify_tier1(prompt)
            .unwrap_or((RouteKind::Direct, "Default fallback to direct response".into()))
    }

    pub fn build_tier2_prompt(prompt: &str) -> String {
        let trimmed: String = prompt.trim().chars().take(400).collect();
        CLASSIFIER_PROMPT_TEMPLATE.replace("{prompt}", &trimmed)
    }

    pub fn parse_tier2_response(raw: &str) -> (RouteKind, String) {
        if raw.trim().to_ascii_uppercase().contains("PLAN") {
            (
                RouteKind::Plan,
                "Model classified as multi-step engineering task".into(),
            )
        } else {
            (
                RouteKind::Direct,
                "Model classified as direct response".into(),
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direct_greetings_and_questions() {
        let c = PromptClassifier::new(ClassifierMode::Auto);
        for msg in [
            "hi",
            "hello there",
            "good morning",
            "hey",
            "who are you",
            "what is rust?",
            "explain recursion in simple terms",
            "tell me how i can multiply 2 matrices.",
            "summarize this paragraph",
            "difference between sql and nosql",
        ] {
            let (route, _) = c.classify_offline(msg);
            assert_eq!(route, RouteKind::Direct, "Failed on: {msg}");
        }
    }

    #[test]
    fn planning_triggers() {
        let c = PromptClassifier::new(ClassifierMode::Auto);
        for msg in [
            "refactor the entire auth module",
            "build a new web scraping pipeline",
            "find and fix all failing unit tests",
            "deploy the application to production step by step",
        ] {
            let (route, _) = c.classify_offline(msg);
            assert_eq!(route, RouteKind::Plan, "Failed on: {msg}");
        }
    }

    #[test]
    fn greeting_prefix_does_not_swallow_multi_file_workspace_task() {
        let c = PromptClassifier::new(ClassifierMode::Auto);
        let tier1 = c.classify_tier1(
            "hello. give me a summary of all the planned trips as per the files in this workspace",
        );
        assert!(
            tier1.is_none(),
            "Multi-file workspace prompt must pass through to Tier-2 LLM classifier"
        );
        assert_eq!(PromptClassifier::parse_tier2_response("PLAN").0, RouteKind::Plan);
    }

    #[test]
    fn mode_overrides_work() {
        let always = PromptClassifier::new(ClassifierMode::AlwaysPlan);
        assert_eq!(always.classify_offline("hello").0, RouteKind::Plan);

        let direct = PromptClassifier::new(ClassifierMode::DirectOnly);
        assert_eq!(
            direct.classify_offline("refactor everything and build a new service").0,
            RouteKind::Direct
        );
    }
}
