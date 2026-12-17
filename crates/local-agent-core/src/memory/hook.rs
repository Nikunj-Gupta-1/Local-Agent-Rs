use crate::memory::store::MemoryStore;
use crate::types::MemoryItem;

/// Retrieve relevant past memories and format a bounded cited `[MEM-xxxxxxxx]` markdown block.
pub async fn get_memory_context(
    store: &MemoryStore,
    query: &str,
    project_path: &str,
    top_k: usize,
    max_chars: usize,
) -> (String, Vec<MemoryItem>) {
    let Ok(memories) = store
        .query_memories(query, Some(project_path), top_k, 0.48)
        .await
    else {
        return (String::new(), Vec::new());
    };
    if memories.is_empty() {
        return (String::new(), Vec::new());
    }

    let mut lines = vec![
        "## Optional Background Notes from Past Sessions (IGNORE completely if unrelated to the current user request)"
            .to_string(),
        "Only reference these if they directly relate to what the user is asking right now:"
            .to_string(),
    ];

    let mut kept = Vec::new();
    let mut running_chars: usize = lines.iter().map(|l| l.len() + 1).sum();
    let per_item_cap = (max_chars / top_k.max(1)).max(160);

    for item in memories {
        let cat = capitalize(&item.category);
        let score = item.score.unwrap_or(0.0);
        let mut content = item.content.trim().to_string();
        if max_chars > 0 && content.chars().count() > per_item_cap {
            let truncated: String = content.chars().take(per_item_cap.saturating_sub(3)).collect();
            content = format!("{truncated}...");
        }
        let line = format!("- [{} | {cat} | score={score:.2}]: {content}", item.cite_id);
        if max_chars > 0 && !kept.is_empty() && running_chars + line.len() + 1 > max_chars {
            break;
        }
        running_chars += line.len() + 1;
        lines.push(line);
        kept.push(item);
    }

    lines.push(String::new());
    (lines.join("\n"), kept)
}

fn capitalize(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => "Info".to_string(),
    }
}
