use crate::memory::store::MemoryStore;

/// Harvest scratchpad discoveries, architecture notes, and resolved task summaries into long-term RAG memory.
pub async fn harvest_session_memory(
    store: &MemoryStore,
    project_path: &str,
    session_id: &str,
    goal: &str,
    discoveries: &[String],
    notes: &[String],
    solution_summary: &str,
) {
    for d in discoveries {
        let clean = d.trim().trim_start_matches('-').trim();
        if clean.len() > 8 {
            let _ = store
                .add_memory(clean, "discovery", project_path, session_id, None)
                .await;
        }
    }

    for n in notes {
        let clean = n.trim().trim_start_matches('-').trim();
        if clean.len() > 8 {
            let _ = store
                .add_memory(clean, "architecture", project_path, session_id, None)
                .await;
        }
    }

    let trimmed_sol = solution_summary.trim();
    if trimmed_sol.len() > 15 {
        let snippet: String = trimmed_sol.chars().take(400).collect();
        let entry = format!("Goal: {goal} | Resolution: {snippet}");
        let _ = store
            .add_memory(&entry, "solution", project_path, session_id, None)
            .await;
    }
}
