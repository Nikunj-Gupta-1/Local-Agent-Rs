use crate::memory::store::MemoryStore;
use serde_json::{json, Value};

pub async fn recall_memory(store: &MemoryStore, query: &str, project_path: &str) -> Value {
    match store
        .query_memories(query, Some(project_path), 5, 0.25)
        .await
    {
        Ok(results) => {
            let matches: Vec<Value> = results
                .iter()
                .map(|r| {
                    json!({
                        "cite_id": r.cite_id,
                        "category": r.category,
                        "content": r.content,
                        "score": r.score.unwrap_or(0.0),
                        "timestamp": r.timestamp,
                    })
                })
                .collect();
            json!({
                "ok": true,
                "query": query,
                "count": matches.len(),
                "matches": matches,
            })
        }
        Err(err) => json!({
            "ok": false,
            "query": query,
            "error": err.to_string(),
        }),
    }
}
