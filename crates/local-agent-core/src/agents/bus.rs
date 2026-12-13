use crate::types::{AgentBusMessage, AgentEvent};
use chrono::Local;
use serde_json::{json, Value};

#[derive(Debug, Default, Clone)]
pub struct CollaborationBus {
    pub messages: Vec<AgentBusMessage>,
}

impl CollaborationBus {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear(&mut self) {
        self.messages.clear();
    }

    pub fn send(
        &mut self,
        sender: impl Into<String>,
        recipient: impl Into<String>,
        message_type: impl Into<String>,
        summary: impl Into<String>,
        payload: Option<Value>,
    ) -> AgentEvent {
        let msg = AgentBusMessage {
            sender: sender.into(),
            recipient: recipient.into(),
            message_type: message_type.into(),
            summary: summary.into(),
            payload: payload.unwrap_or_else(|| json!({})),
            timestamp: Local::now().to_rfc3339(),
        };
        self.messages.push(msg.clone());
        AgentEvent::AgentMessage { message: msg }
    }

    pub fn format_recent_log(&self, limit: usize) -> String {
        if self.messages.is_empty() {
            return "(no prior agent messages)".to_string();
        }
        let start = self.messages.len().saturating_sub(limit);
        self.messages[start..]
            .iter()
            .map(|m| format!("- [{} -> {}] ({}): {}", m.sender, m.recipient, m.message_type, m.summary))
            .collect::<Vec<_>>()
            .join("\n")
    }
}
