use std::collections::HashMap;

use anyhow::{anyhow, Result};
use rusqlite::{params, Connection};
use serde_json::{json, Value};

use crate::{config::Config, fts::fts_query_from_user, npy::EmbeddingsMatrix};

pub struct DocIndex {
    meta: Value,
    embedding_model: String,

    conn: Connection,
    chunk_ids: Vec<String>,

    emb: EmbeddingsMatrix,
    alpha_lex: f32,
}

impl DocIndex {
    pub fn load(cfg: &Config) -> Result<Self> {
        let meta_txt = std::fs::read_to_string(&cfg.meta_path)?;
        let meta: Value = serde_json::from_str(&meta_txt)?;

        let embedding_model = meta
            .get("embedding_model")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .or_else(|| std::env::var("EMBEDDING_MODEL").ok())
            .unwrap_or_else(|| "text-embedding-3-small".to_string());

        let conn = Connection::open(&cfg.db_path)?;
        conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL;")?;

        // IMPORTANT: put stmt/rows in a scope so they drop before moving conn into Self
        let chunk_ids: Vec<String> = {
            let mut stmt = conn.prepare("SELECT chunk_id FROM chunks ORDER BY idx")?;
            let mut rows = stmt.query([])?;

            let mut ids = Vec::new();
            while let Some(r) = rows.next()? {
                let id: String = r.get(0)?;
                ids.push(id);
            }
            ids
        };

        let emb = EmbeddingsMatrix::load(&cfg.emb_path, cfg.emb_load_mode, cfg.emb_auto_mmap_threshold_mb)?;

        if emb.rows() != chunk_ids.len() {
            return Err(anyhow!(
                "embeddings rows != chunks rows: emb.rows={} chunks={}",
                emb.rows(),
                chunk_ids.len()
            ));
        }

        Ok(Self {
            meta,
            embedding_model,
            conn,
            chunk_ids,
            emb,
            alpha_lex: cfg.alpha_lex,
        })
    }

    pub fn rows(&self) -> usize {
        self.emb.rows()
    }

    pub fn dim(&self) -> usize {
        self.emb.dim()
    }

    pub fn embedding_model(&self) -> &str {
        &self.embedding_model
    }

    pub fn meta(&self) -> &Value {
        &self.meta
    }

    pub fn docs_list_sources(&self, limit: i64) -> Result<Value> {
        let limit = limit.clamp(1, 2000);

        let mut stmt = self.conn.prepare(
            r#"
            SELECT source_relpath, source_type, COUNT(*) as chunks
            FROM chunks
            GROUP BY source_relpath, source_type
            ORDER BY source_type, source_relpath
            LIMIT ?1
            "#,
        )?;

        let mut rows = stmt.query(params![limit])?;

        let mut sources = Vec::new();
        while let Some(r) = rows.next()? {
            let rel: String = r.get(0)?;
            let ty: String = r.get(1)?;
            let chunks: i64 = r.get(2)?;
            sources.push(json!({"source_relpath": rel, "source_type": ty, "chunks": chunks}));
        }

        Ok(json!({
            "meta": self.meta,
            "sources": sources
        }))
    }

    pub fn docs_get_chunk(&self, chunk_id: &str) -> Result<Value> {
        let mut stmt = self.conn.prepare(
            r#"
            SELECT chunk_id, source_relpath, source_abspath, source_type, locator_json, text
            FROM chunks
            WHERE chunk_id = ?1
            "#,
        )?;

        let row = stmt.query_row(params![chunk_id], |r| {
            let chunk_id: String = r.get(0)?;
            let source_relpath: String = r.get(1)?;
            let source_abspath: String = r.get(2)?;
            let source_type: String = r.get(3)?;
            let locator_json: String = r.get(4)?;
            let text: String = r.get(5)?;
            Ok((chunk_id, source_relpath, source_abspath, source_type, locator_json, text))
        });

        match row {
            Ok((chunk_id, source_relpath, source_abspath, source_type, locator_json, text)) => {
                let locator: Value = serde_json::from_str(&locator_json).unwrap_or(json!({}));
                Ok(json!({
                    "chunk_id": chunk_id,
                    "source_relpath": source_relpath,
                    "source_abspath": source_abspath,
                    "source_type": source_type,
                    "locator": locator,
                    "text": text
                }))
            }
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(json!({"error":"not_found","chunk_id": chunk_id})),
            Err(e) => Err(e.into()),
        }
    }

    pub fn docs_search_with_qv(&self, query: &str, top_k: i64, qv: &[f32]) -> Result<Value> {
        let query = query.trim();
        if query.is_empty() {
            return Ok(json!({"results": [], "meta": self.meta}));
        }

        if qv.len() != self.dim() {
            return Err(anyhow!("query embedding dim mismatch: got {}, expected {}", qv.len(), self.dim()));
        }

        let top_k = top_k.clamp(1, 20) as usize;
        let mut warnings: Vec<String> = Vec::new();

        // --- Vector search ---
        let mut vec_scores: Vec<(usize, f32)> = Vec::with_capacity(self.rows());
        for i in 0..self.rows() {
            let row = self.emb.row(i).unwrap();
            vec_scores.push((i, dot(row, qv)));
        }
        vec_scores.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));

        let take_n = std::cmp::min(self.rows(), std::cmp::max(50, top_k * 8));

        // candidates: chunk_id -> (vec, lex)
        let mut candidates: HashMap<String, (f32, f32)> = HashMap::new();
        for (i, s) in vec_scores.iter().take(take_n) {
            let chunk_id = self.chunk_ids[*i].clone();
            let entry = candidates.entry(chunk_id).or_insert((0.0, 0.0));
            entry.0 = *s;
        }

        // --- Lexical (FTS) search ---
        let fts_q = fts_query_from_user(query);

        if !fts_q.is_empty() {
            // Put all sqlite stmt/rows inside a block so they drop before finish_search uses conn again.
            let lex_result: Result<()> = (|| {
                let mut stmt = self.conn.prepare(
                    r#"
                    SELECT chunk_id, bm25(chunks_fts) AS rank
                    FROM chunks_fts
                    WHERE chunks_fts MATCH ?1
                    ORDER BY rank
                    LIMIT ?2
                    "#,
                )?;

                let mut rows = stmt.query(params![fts_q.clone(), std::cmp::max(50, top_k * 8) as i64])?;
                while let Some(r) = rows.next()? {
                    let chunk_id: String = r.get(0)?;
                    let rank: f32 = r.get::<_, f64>(1).unwrap_or(0.0) as f32;

                    let rank0 = if rank < 0.0 { 0.0 } else { rank };
                    let lex = 1.0 / (1.0 + rank0);

                    let entry = candidates.entry(chunk_id).or_insert((0.0, 0.0));
                    entry.1 = lex;
                }

                Ok(())
            })();

            if let Err(e) = lex_result {
                warnings.push(format!("FTS disabled for this query due to error: {}", e));
            }
        }

        // IMPORTANT: compute fts_debug before moving warnings into finish_search
        let fts_debug = if warnings.is_empty() { None } else { Some(fts_q) };
        self.finish_search(candidates, top_k, warnings, fts_debug)
    }

    fn finish_search(
        &self,
        candidates: HashMap<String, (f32, f32)>,
        top_k: usize,
        warnings: Vec<String>,
        fts_query: Option<String>,
    ) -> Result<Value> {
        let mut scored: Vec<(String, f32)> = Vec::with_capacity(candidates.len());
        for (chunk_id, (vec, lex)) in candidates {
            scored.push((chunk_id, vec + self.alpha_lex * lex));
        }
        scored.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));

        let mut results = Vec::new();

        for (chunk_id, score) in scored.into_iter().take(top_k) {
            let c = self.docs_get_chunk(&chunk_id)?;
            if c.get("error").is_some() {
                continue;
            }

            let text = c.get("text").and_then(|v| v.as_str()).unwrap_or("");
            let preview = if text.chars().count() > 900 {
                text.chars().take(900).collect::<String>() + "…"
            } else {
                text.to_string()
            };

            results.push(json!({
                "chunk_id": c["chunk_id"],
                "score": score,
                "source_relpath": c["source_relpath"],
                "source_type": c["source_type"],
                "locator": c["locator"],
                "preview": preview
            }));
        }

        let mut out = json!({
            "results": results,
            "meta": self.meta
        });

        if !warnings.is_empty() {
            out["warnings"] = json!(warnings);
            if let Some(q) = fts_query {
                out["fts_query"] = json!(q);
            }
        }

        Ok(out)
    }
}

fn dot(a: &[f32], b: &[f32]) -> f32 {
    let mut s = 0.0f32;
    for (x, y) in a.iter().zip(b.iter()) {
        s += x * y;
    }
    s
}
