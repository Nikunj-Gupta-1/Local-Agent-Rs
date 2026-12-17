pub mod agents;
pub mod classifier;
pub mod compactor;
pub mod config;
pub mod context;
pub mod hitl;
pub mod memory;
pub mod providers;
pub mod scratchpad;
pub mod session;
pub mod skills;
pub mod tools;
pub mod types;

pub const DEFAULT_SYSTEM_PROMPT: &str = include_str!("../../../prompts/system.txt");
pub const DEFAULT_LIGHT_SYSTEM_PROMPT: &str = include_str!("../../../prompts/system_light.txt");
pub const DEFAULT_DEEP_SYSTEM_PROMPT: &str = include_str!("../../../prompts/system_deep.txt");
pub const DEFAULT_KNOWLEDGE_BASE_JSON: &str = include_str!("../../../knowledge/agent_kb.json");
