use crate::types::MemoryItem;
use crate::DEFAULT_KNOWLEDGE_BASE_JSON;
use rusqlite::{params, Connection};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use thiserror::Error;
use uuid::Uuid;

const FALLBACK_DIM: usize = 128;

const STOPWORDS: &[&str] = &[
    "a", "an", "and", "are", "as", "at", "be", "but", "by", "for", "from", "has", "have", "how",
    "i", "if", "in", "into", "is", "it", "its", "me", "must", "now", "of", "on", "or", "our",
    "should", "so", "that", "the", "their", "then", "there", "these", "this", "to", "us", "was",
    "we", "what", "when", "where", "which", "who", "will", "with", "you", "your",
];

#[derive(Debug, Error)]
pub enum MemoryError {
    #[error("SQLite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

pub fn tokenize(text: &str) -> Vec<String> {
    let mut raw = Vec::new();
    let mut current = String::new();
    for ch in text.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '_' | '.' | '-') {
            current.push(ch.to_ascii_lowercase());
        } else if !current.is_empty() {
            if current.len() >= 2 {
                raw.push(std::mem::take(&mut current));
            } else {
                current.clear();
            }
        }
    }
    if current.len() >= 2 {
        raw.push(current);
    }

    let filtered: Vec<String> = raw
        .iter()
        .filter(|t| !STOPWORDS.contains(&t.as_str()))
        .cloned()
        .collect();
    if filtered.is_empty() { raw } else { filtered }
}

/// Deterministic L2-normalized character 3-gram vector fallback (zero external dependencies).
pub fn trigram_embedding(text: &str) -> Vec<f32> {
    let clean: String = text
        .to_ascii_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if clean.is_empty() {
        return Vec::new();
    }
    let padded = format!(" {clean} ");
    let chars: Vec<char> = padded.chars().collect();
    let mut vec = vec![0.0f32; FALLBACK_DIM];
    if chars.len() >= 3 {
        let mut gram = String::with_capacity(12);
        for win in chars.windows(3) {
            gram.clear();
            gram.extend(win.iter());
            let bucket = (crc32fast::hash(gram.as_bytes()) as usize) % FALLBACK_DIM;
            vec[bucket] += 1.0;
        }
    } else {
        let bucket = (crc32fast::hash(padded.as_bytes()) as usize) % FALLBACK_DIM;
        vec[bucket] += 1.0;
    }

    let norm = vec.iter().map(|v| v * v).sum::<f32>().sqrt();
    if norm > 0.0 {
        for v in &mut vec {
            *v /= norm;
        }
    }
    vec
}

pub fn pack_f32_blob(vec: &[f32]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(vec.len() * 4);
    for &v in vec {
        bytes.extend_from_slice(&v.to_le_bytes());
    }
    bytes
}

pub fn unpack_f32_blob(bytes: &[u8]) -> Vec<f32> {
    bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|&chunk| f32::from_le_bytes(chunk))
        .collect()
}

pub fn cosine_similarity(a: &[f32], b: &[f32]) -> f64 {
    if a.is_empty() || a.len() != b.len() {
        return 0.0;
    }
    let mut dot = 0.0f64;
    let mut n1 = 0.0f64;
    let mut n2 = 0.0f64;
    for (&x, &y) in a.iter().zip(b.iter()) {
        let xf = f64::from(x);
        let yf = f64::from(y);
        dot += xf * yf;
        n1 += xf * xf;
        n2 += yf * yf;
    }
    let denom = n1.sqrt() * n2.sqrt();
    if denom == 0.0 { 0.0 } else { dot / denom }
}

pub struct MemoryStore {
    db_path: PathBuf,
    conn: Mutex<Connection>,
    ollama_url: String,
    enable_ollama_embeddings: bool,
    ollama_retry_cooldown: Duration,
    ollama_unavailable_until: Mutex<Option<Instant>>,
    http: reqwest::Client,
}

impl MemoryStore {
    pub fn open(
        db_path: &Path,
        ollama_url: &str,
        auto_seed: bool,
        enable_ollama_embeddings: bool,
    ) -> Result<Self, MemoryError> {
        if let Some(parent) = db_path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(db_path)?;
        conn.busy_timeout(Duration::from_secs(5))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;

        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_millis(350))
            .timeout(Duration::from_millis(1500))
            .build()
            .expect("reqwest client builds");

        let store = Self {
            db_path: db_path.to_path_buf(),
            conn: Mutex::new(conn),
            ollama_url: ollama_url.trim_end_matches('/').to_string(),
            enable_ollama_embeddings,
            ollama_retry_cooldown: Duration::from_secs(300),
            ollama_unavailable_until: Mutex::new(None),
            http,
        };
        store.init_schema()?;
        if auto_seed {
            let _ = store.seed_default_kb();
        }
        Ok(store)
    }

    pub fn db_path(&self) -> &Path {
        &self.db_path
    }

    fn init_schema(&self) -> Result<(), MemoryError> {
        let conn = self.conn.lock().expect("memory db mutex");
        conn.execute_batch(
            "
            CREATE TABLE IF NOT EXISTS memories (
                rowid INTEGER PRIMARY KEY AUTOINCREMENT,
                id TEXT UNIQUE NOT NULL,
                session_id TEXT NOT NULL,
                project_path TEXT NOT NULL,
                timestamp TEXT NOT NULL,
                category TEXT NOT NULL,
                content TEXT NOT NULL,
                embedding_blob BLOB,
                embedding_dim INTEGER NOT NULL DEFAULT 0,
                metadata_json TEXT NOT NULL DEFAULT '{}'
            );
            CREATE INDEX IF NOT EXISTS idx_memories_project ON memories(project_path);
            CREATE INDEX IF NOT EXISTS idx_memories_category ON memories(category);

            CREATE VIRTUAL TABLE IF NOT EXISTS memories_fts USING fts5(
                content,
                category,
                content='memories',
                content_rowid='rowid',
                tokenize='porter unicode61'
            );

            CREATE TRIGGER IF NOT EXISTS memories_ai AFTER INSERT ON memories BEGIN
                INSERT INTO memories_fts(rowid, content, category)
                VALUES (new.rowid, new.content, new.category);
            END;
            CREATE TRIGGER IF NOT EXISTS memories_ad AFTER DELETE ON memories BEGIN
                INSERT INTO memories_fts(memories_fts, rowid, content, category)
                VALUES ('delete', old.rowid, old.content, old.category);
            END;
            CREATE TRIGGER IF NOT EXISTS memories_au AFTER UPDATE ON memories BEGIN
                INSERT INTO memories_fts(memories_fts, rowid, content, category)
                VALUES ('delete', old.rowid, old.content, old.category);
                INSERT INTO memories_fts(rowid, content, category)
                VALUES (new.rowid, new.content, new.category);
            END;
            ",
        )?;
        Ok(())
    }

    /// Seed curated domain knowledge synchronously using trigram vectors (zero startup HTTP stall).
    pub fn seed_default_kb(&self) -> Result<usize, MemoryError> {
        let Ok(entries) = serde_json::from_str::<Vec<Value>>(DEFAULT_KNOWLEDGE_BASE_JSON) else {
            return Ok(0);
        };
        let mut added = 0usize;
        for item in entries {
            let content = item
                .get("content")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if content.is_empty() {
                continue;
            }
            let category = item
                .get("category")
                .and_then(Value::as_str)
                .unwrap_or("knowledge");
            let mut meta = BTreeMap::new();
            if let Some(kb_id) = item.get("id").and_then(Value::as_str) {
                meta.insert("kb_id".to_string(), Value::String(kb_id.to_string()));
            }
            meta.insert(
                "source".to_string(),
                Value::String("knowledge/agent_kb.json".to_string()),
            );

            let emb = trigram_embedding(content);
            if self.insert_with_embedding(content, category, "", "seed_kb", &emb, &meta)? {
                added += 1;
            }
        }
        Ok(added)
    }

    /// Compute dense vector via Ollama `nomic-embed-text` (with 300s offline circuit breaker),
    /// falling back instantaneously to deterministic 128-dim character-trigram vectors.
    pub async fn compute_embedding(&self, text: &str) -> Vec<f32> {
        let now = Instant::now();
        let should_try_ollama = self.enable_ollama_embeddings && {
            let guard = self.ollama_unavailable_until.lock().expect("breaker mutex");
            guard.is_none_or(|until| now >= until)
        };

        if should_try_ollama {
            let url = format!("{}/api/embeddings", self.ollama_url);
            let res = self
                .http
                .post(&url)
                .json(&serde_json::json!({
                    "model": "nomic-embed-text",
                    "prompt": text,
                }))
                .send()
                .await;

            if let Ok(resp) = res
                && resp.status().is_success()
                && let Ok(val) = resp.json::<Value>().await
                && let Some(arr) = val.get("embedding").and_then(Value::as_array)
            {
                let vec: Vec<f32> = arr
                    .iter()
                    .filter_map(|v| v.as_f64().map(|f| f as f32))
                    .collect();
                if !vec.is_empty() {
                    return vec;
                }
            }

            // Trip circuit breaker so offline / remote-only runs never stall again
            let mut guard = self.ollama_unavailable_until.lock().expect("breaker mutex");
            *guard = Some(Instant::now() + self.ollama_retry_cooldown);
        }

        trigram_embedding(text)
    }

    fn insert_with_embedding(
        &self,
        content: &str,
        category: &str,
        project_path: &str,
        session_id: &str,
        embedding: &[f32],
        metadata: &BTreeMap<String, Value>,
    ) -> Result<bool, MemoryError> {
        let conn = self.conn.lock().expect("memory db mutex");
        let existing: Option<String> = conn
            .query_row(
                "SELECT id FROM memories WHERE project_path = ?1 AND content = ?2",
                params![project_path, content],
                |row| row.get(0),
            )
            .ok();
        if existing.is_some() {
            return Ok(false);
        }

        let id = Uuid::new_v4().to_string();
        let ts = chrono::Utc::now().to_rfc3339();
        let blob = pack_f32_blob(embedding);
        let dim = embedding.len() as i64;
        let meta_str = serde_json::to_string(metadata).unwrap_or_else(|_| "{}".to_string());

        conn.execute(
            "INSERT INTO memories (id, session_id, project_path, timestamp, category, content, embedding_blob, embedding_dim, metadata_json)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![id, session_id, project_path, ts, category, content, blob, dim, meta_str],
        )?;
        Ok(true)
    }

    pub async fn add_memory(
        &self,
        content: &str,
        category: &str,
        project_path: &str,
        session_id: &str,
        metadata: Option<BTreeMap<String, Value>>,
    ) -> Result<String, MemoryError> {
        let trimmed = content.trim();
        if trimmed.is_empty() {
            return Ok(String::new());
        }
        let emb = self.compute_embedding(trimmed).await;
        let meta = metadata.unwrap_or_default();

        let conn = self.conn.lock().expect("memory db mutex");
        if let Ok(existing_id) = conn.query_row(
            "SELECT id FROM memories WHERE project_path = ?1 AND content = ?2",
            params![project_path, trimmed],
            |row| row.get::<_, String>(0),
        ) {
            return Ok(existing_id);
        }

        let id = Uuid::new_v4().to_string();
        let ts = chrono::Utc::now().to_rfc3339();
        let blob = pack_f32_blob(&emb);
        let dim = emb.len() as i64;
        let meta_str = serde_json::to_string(&meta).unwrap_or_else(|_| "{}".to_string());

        conn.execute(
            "INSERT INTO memories (id, session_id, project_path, timestamp, category, content, embedding_blob, embedding_dim, metadata_json)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![id, session_id, project_path, ts, category, trimmed, blob, dim, meta_str],
        )?;
        Ok(id)
    }

    /// Hybrid FTS5 BM25 + packed `f32` cosine vector retrieval.
    pub async fn query_memories(
        &self,
        query: &str,
        project_path: Option<&str>,
        top_k: usize,
        min_score: f64,
    ) -> Result<Vec<MemoryItem>, MemoryError> {
        let trimmed = query.trim();
        if trimmed.is_empty() || top_k == 0 {
            return Ok(Vec::new());
        }

        let q_tokens = tokenize(trimmed);
        let q_emb = self.compute_embedding(trimmed).await;

        let conn = self.conn.lock().expect("memory db mutex");

        // 1. Fast native SQLite FTS5 BM25 scores (bm25() returns negative values; negate for positive rank)
        let mut fts_scores: HashMap<i64, f64> = HashMap::new();
        let mut unique_terms = HashSet::new();
        let content_terms: Vec<String> = q_tokens
            .iter()
            .filter(|t| !is_memory_stopword(t))
            .filter(|t| unique_terms.insert((*t).clone()))
            .take(32)
            .cloned()
            .collect();
        let effective_terms: Vec<String> = if content_terms.is_empty() {
            let mut seen = HashSet::new();
            q_tokens
                .iter()
                .filter(|t| seen.insert((*t).clone()))
                .take(16)
                .cloned()
                .collect()
        } else {
            content_terms
        };
        let fts_terms: Vec<String> = effective_terms
            .iter()
            .map(|t| format!("\"{}\"", t.replace('"', "")))
            .collect();

        if !fts_terms.is_empty() {
            let match_expr = fts_terms.join(" OR ");
            let mut stmt = conn.prepare(
                "SELECT rowid, bm25(memories_fts) FROM memories_fts WHERE memories_fts MATCH ?1",
            )?;
            if let Ok(rows) = stmt.query_map(params![match_expr], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, f64>(1)?))
            }) {
                for (rowid, raw_neg) in rows.flatten() {
                    let pos = (-raw_neg).max(0.0);
                    if pos > 0.0 {
                        fts_scores.insert(rowid, pos);
                    }
                }
            }
        }

        // 2. Load candidate rows (scoped to project + global KB) and fuse FTS5 BM25 + packed f32 cosine
        struct RowData {
            rowid: i64,
            id: String,
            session_id: String,
            project_path: String,
            timestamp: String,
            category: String,
            content: String,
            embedding_blob: Vec<u8>,
            metadata_json: String,
        }

        let mut rows_out: Vec<RowData> = Vec::new();
        if let Some(proj) = project_path.filter(|p| !p.is_empty()) {
            let mut stmt = conn.prepare(
                "SELECT rowid, id, session_id, project_path, timestamp, category, content, embedding_blob, metadata_json
                 FROM memories WHERE project_path = ?1 OR project_path = ''",
            )?;
            let iter = stmt.query_map(params![proj], |r| {
                Ok(RowData {
                    rowid: r.get(0)?,
                    id: r.get(1)?,
                    session_id: r.get(2)?,
                    project_path: r.get(3)?,
                    timestamp: r.get(4)?,
                    category: r.get(5)?,
                    content: r.get(6)?,
                    embedding_blob: r.get::<_, Option<Vec<u8>>>(7)?.unwrap_or_default(),
                    metadata_json: r.get(8)?,
                })
            })?;
            for item in iter.flatten() {
                rows_out.push(item);
            }
        } else {
            let mut stmt = conn.prepare(
                "SELECT rowid, id, session_id, project_path, timestamp, category, content, embedding_blob, metadata_json
                 FROM memories",
            )?;
            let iter = stmt.query_map([], |r| {
                Ok(RowData {
                    rowid: r.get(0)?,
                    id: r.get(1)?,
                    session_id: r.get(2)?,
                    project_path: r.get(3)?,
                    timestamp: r.get(4)?,
                    category: r.get(5)?,
                    content: r.get(6)?,
                    embedding_blob: r.get::<_, Option<Vec<u8>>>(7)?.unwrap_or_default(),
                    metadata_json: r.get(8)?,
                })
            })?;
            for item in iter.flatten() {
                rows_out.push(item);
            }
        }

        let max_bm25 = fts_scores.values().copied().fold(0.0f64, f64::max);

        let mut q_trigram_lazy: Option<Vec<f32>> = None;
        let mut scored: Vec<MemoryItem> = Vec::new();
        for row in rows_out {
            let raw_b = fts_scores.get(&row.rowid).copied().unwrap_or(0.0);
            let row_tokens: HashSet<String> = tokenize(&row.content).into_iter().collect();
            let matched_terms = effective_terms
                .iter()
                .filter(|t| row_tokens.contains(*t))
                .count();
            let coverage = if effective_terms.is_empty() {
                0.0
            } else {
                (matched_terms as f64 / effective_terms.len().min(4) as f64).min(1.0)
            };

            let bm25_norm = if raw_b > 0.0 && matched_terms > 0 {
                let mut base = raw_b / (raw_b + 1.2);
                if max_bm25 > 0.0 {
                    base = base.max(0.85 * (raw_b / max_bm25));
                }
                base * (0.20 + 0.80 * coverage)
            } else {
                0.0
            };

            let stored_emb = unpack_f32_blob(&row.embedding_blob);
            let (raw_vec, is_trigram) = if !q_emb.is_empty()
                && stored_emb.len() == q_emb.len()
                && q_emb.len() != FALLBACK_DIM
            {
                (cosine_similarity(&q_emb, &stored_emb).max(0.0), false)
            } else if stored_emb.len() == FALLBACK_DIM {
                let q_tri = q_trigram_lazy.get_or_insert_with(|| trigram_embedding(trimmed));
                (cosine_similarity(q_tri, &stored_emb).max(0.0), true)
            } else if q_emb.len() == FALLBACK_DIM {
                let fb = trigram_embedding(&row.content);
                (cosine_similarity(&q_emb, &fb).max(0.0), true)
            } else {
                (0.0, true)
            };
            // Character-trigram cosine between two unrelated English sentences sits around ~0.40-0.55;
            // subtract baseline when zero content terms overlap so unrelated memories never leak.
            let vec_score = if is_trigram && matched_terms == 0 {
                ((raw_vec - 0.58).max(0.0)) / 0.42
            } else {
                raw_vec
            };

            let mut final_score = if bm25_norm > 0.0 {
                (0.65 * bm25_norm) + (0.35 * vec_score)
            } else {
                0.55 * vec_score
            };

            if let Some(proj) = project_path
                && !proj.is_empty()
                && row.project_path == proj
                && final_score > 0.0
            {
                final_score = (final_score + 0.04).min(1.0);
            }

            if final_score >= min_score {
                let cite_id = format!("MEM-{}", row.id.chars().take(8).collect::<String>());
                let metadata: BTreeMap<String, Value> =
                    serde_json::from_str(&row.metadata_json).unwrap_or_default();
                scored.push(MemoryItem {
                    id: row.id,
                    cite_id,
                    session_id: row.session_id,
                    project_path: row.project_path,
                    timestamp: row.timestamp,
                    category: row.category,
                    content: row.content,
                    score: Some((final_score * 1000.0).round() / 1000.0),
                    metadata,
                });
            }
        }

        scored.sort_by(|a, b| {
            b.score
                .unwrap_or(0.0)
                .partial_cmp(&a.score.unwrap_or(0.0))
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        scored.truncate(top_k);
        Ok(scored)
    }

    pub fn list_memories(
        &self,
        project_path: Option<&str>,
        limit: usize,
    ) -> Result<Vec<MemoryItem>, MemoryError> {
        let conn = self.conn.lock().expect("memory db mutex");
        let mut results = Vec::new();
        let lim = limit as i64;

        let map_row = |r: &rusqlite::Row<'_>| -> rusqlite::Result<MemoryItem> {
            let id: String = r.get(0)?;
            let cite_id = format!("MEM-{}", id.chars().take(8).collect::<String>());
            let meta_str: String = r.get(6)?;
            Ok(MemoryItem {
                id,
                cite_id,
                session_id: r.get(1)?,
                project_path: r.get(2)?,
                timestamp: r.get(3)?,
                category: r.get(4)?,
                content: r.get(5)?,
                score: None,
                metadata: serde_json::from_str(&meta_str).unwrap_or_default(),
            })
        };

        if let Some(proj) = project_path.filter(|p| !p.is_empty()) {
            let mut stmt = conn.prepare(
                "SELECT id, session_id, project_path, timestamp, category, content, metadata_json
                 FROM memories WHERE project_path = ?1 OR project_path = ''
                 ORDER BY timestamp DESC LIMIT ?2",
            )?;
            for item in stmt.query_map(params![proj, lim], map_row)?.flatten() {
                results.push(item);
            }
        } else {
            let mut stmt = conn.prepare(
                "SELECT id, session_id, project_path, timestamp, category, content, metadata_json
                 FROM memories ORDER BY timestamp DESC LIMIT ?1",
            )?;
            for item in stmt.query_map(params![lim], map_row)?.flatten() {
                results.push(item);
            }
        }

        Ok(results)
    }

    pub fn delete_memory(&self, memory_id: &str) -> Result<bool, MemoryError> {
        let conn = self.conn.lock().expect("memory db mutex");
        let rows = conn.execute("DELETE FROM memories WHERE id = ?1", params![memory_id])?;
        Ok(rows > 0)
    }

    pub fn clear_memories(&self, project_path: Option<&str>) -> Result<usize, MemoryError> {
        let conn = self.conn.lock().expect("memory db mutex");
        let rows = if let Some(proj) = project_path.filter(|p| !p.is_empty()) {
            conn.execute("DELETE FROM memories WHERE project_path = ?1", params![proj])?
        } else {
            conn.execute("DELETE FROM memories", [])?
        };
        Ok(rows)
    }
}

fn is_memory_stopword(token: &str) -> bool {
    matches!(
        token,
        "the"
            | "and"
            | "for"
            | "with"
            | "that"
            | "this"
            | "from"
            | "into"
            | "about"
            | "your"
            | "have"
            | "what"
            | "when"
            | "where"
            | "which"
            | "there"
            | "their"
            | "would"
            | "could"
            | "should"
            | "will"
            | "just"
            | "more"
            | "also"
            | "than"
            | "then"
            | "them"
            | "they"
            | "been"
            | "were"
            | "being"
            | "some"
            | "such"
            | "only"
            | "make"
            | "write"
            | "create"
            | "build"
            | "latest"
            | "recent"
            | "please"
            | "help"
            | "want"
            | "need"
            | "using"
            | "based"
            | "over"
            | "after"
            | "before"
            | "between"
            | "through"
            | "during"
            | "including"
            | "structured"
            | "detailed"
            | "summary"
            | "report"
            | "briefing"
            | "research"
            | "developments"
            | "development"
            | "reply"
            | "briefly"
            | "number"
            | "answer"
            | "question"
            | "explain"
            | "tell"
            | "show"
            | "give"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn hybrid_fts5_vector_lifecycle_and_long_query_citations() {
        let td = tempfile::tempdir().unwrap();
        let db = td.path().join("memory.db");
        let store = MemoryStore::open(&db, "http://127.0.0.1:19999", false, false).unwrap();

        let id1 = store
            .add_memory(
                "Analytics service runs on port 8080 and outputs CSV.",
                "architecture",
                "/test/project",
                "s1",
                None,
            )
            .await
            .unwrap();
        let _id2 = store
            .add_memory(
                "Use cargo test for running automated checks.",
                "discovery",
                "/test/project",
                "s1",
                None,
            )
            .await
            .unwrap();

        let long_q = "We recently decided to review our entire software engineering requirements and deployment setup: \
                      what port and format did the analytics service previously use in this workspace?";
        let results = store
            .query_memories(long_q, Some("/test/project"), 3, 0.25)
            .await
            .unwrap();
        assert!(!results.is_empty());
        assert!(results[0].content.contains("8080"));
        assert!(results[0].cite_id.starts_with("MEM-"));

        assert_eq!(store.list_memories(Some("/test/project"), 20).unwrap().len(), 2);
        assert!(store.delete_memory(&id1).unwrap());
        assert_eq!(store.list_memories(Some("/test/project"), 20).unwrap().len(), 1);
    }

    #[tokio::test]
    async fn ollama_circuit_breaker_skips_http_immediately_when_offline() {
        let td = tempfile::tempdir().unwrap();
        let db = td.path().join("breaker.db");
        // Point to an unused local port so first attempt fails immediately
        let store = MemoryStore::open(&db, "http://127.0.0.1:19998", false, true).unwrap();

        let _ = store.compute_embedding("first probe").await;
        let start = Instant::now();
        let emb = store.compute_embedding("second probe should hit circuit breaker").await;
        assert_eq!(emb.len(), FALLBACK_DIM);
        assert!(
            start.elapsed() < Duration::from_millis(20),
            "Circuit breaker must bypass HTTP with near-zero latency"
        );
    }

    #[tokio::test]
    async fn unrelated_generic_query_does_not_leak_cross_session_memory() {
        let td = tempfile::tempdir().unwrap();
        let db = td.path().join("no_leak.db");
        let store = MemoryStore::open(&db, "http://127.0.0.1:19999", false, false).unwrap();

        store
            .add_memory(
                "The feature plan is now divided into 5 distinct, progressive phases (MVP through Enterprise), providing a clear roadmap for development.",
                "discovery",
                "C:\\Users\\Test\\Desktop",
                "sess_old",
                None,
            )
            .await
            .unwrap();

        let results = store
            .query_memories(
                "Research the latest developments in local LLMs and write a structured briefing with sources.",
                Some("C:\\Users\\Test\\Desktop"),
                3,
                0.25,
            )
            .await
            .unwrap();
        assert!(
            results.is_empty(),
            "Unrelated Desktop memory must not leak on generic words like 'development', got: {results:?}"
        );
    }
}
