use std::path::PathBuf;

use anyhow::{anyhow, Context, Result};
use indexmap::IndexMap;
use rusqlite::{params, Connection};
use sha2::{Digest, Sha256};
use tokio::sync::Mutex;

use crate::{config::{Config, QueryCacheMode}, embed::Embedder};

pub struct EmbeddingCache {
    mode: QueryCacheMode,
    model: String,
    dim: usize,

    max_items: usize,
    ttl_sec: u64,

    // LRU: key -> embedding
    memory: Mutex<IndexMap<String, Vec<f32>>>,

    // persistent cache db
    db_path: PathBuf,
}

impl EmbeddingCache {
    pub fn new(cfg: &Config, dim: usize) -> Result<Self> {
        if cfg.query_cache_mode == QueryCacheMode::Off {
            return Ok(Self {
                mode: cfg.query_cache_mode,
                model: "".to_string(),
                dim,
                max_items: cfg.query_cache_max_items,
                ttl_sec: cfg.query_cache_ttl_sec,
                memory: Mutex::new(IndexMap::new()),
                db_path: cfg.query_cache_db_path.clone(),
            });
        }

        // Ensure sqlite db exists and table created if sqlite/both
        if cfg.query_cache_mode == QueryCacheMode::Sqlite || cfg.query_cache_mode == QueryCacheMode::Both {
            let con = Connection::open(&cfg.query_cache_db_path)
                .with_context(|| format!("open embed cache db {:?}", cfg.query_cache_db_path))?;

            con.execute_batch(
                r#"
                CREATE TABLE IF NOT EXISTS embed_cache (
                  key TEXT PRIMARY KEY,
                  model TEXT NOT NULL,
                  query TEXT NOT NULL,
                  embedding BLOB NOT NULL,
                  created_at INTEGER NOT NULL
                );
                CREATE INDEX IF NOT EXISTS embed_cache_model_created_at
                  ON embed_cache(model, created_at);
                "#,
            )?;
        }

        Ok(Self {
            mode: cfg.query_cache_mode,
            model: "".to_string(), // actual model set lazily on first use
            dim,
            max_items: cfg.query_cache_max_items,
            ttl_sec: cfg.query_cache_ttl_sec,
            memory: Mutex::new(IndexMap::new()),
            db_path: cfg.query_cache_db_path.clone(),
        })
    }

    pub async fn get_or_embed(&mut self, embedder: &Embedder, embedding_model: &str, query: &str) -> Result<Vec<f32>> {
        if self.mode == QueryCacheMode::Off {
            let v = embedder.embed_query(query).await?;
            self.ensure_dim(&v)?;
            return Ok(v);
        }

        if self.model.is_empty() {
            self.model = embedding_model.to_string();
        }

        let norm_q = normalize_query(query);
        let key = cache_key(&self.model, &norm_q);

        // 1) memory
        if self.mode == QueryCacheMode::Memory || self.mode == QueryCacheMode::Both {
            if let Some(v) = self.memory_get(&key).await {
                return Ok(v);
            }
        }

        // 2) sqlite
        if self.mode == QueryCacheMode::Sqlite || self.mode == QueryCacheMode::Both {
            if let Some(v) = self.sqlite_get(&key).await? {
                // warm memory
                if self.mode == QueryCacheMode::Both {
                    self.memory_put(&key, v.clone()).await;
                }
                return Ok(v);
            }
        }

        // 3) miss -> call OpenAI
        let v = embedder.embed_query(&norm_q).await?;
        self.ensure_dim(&v)?;

        // store
        if self.mode == QueryCacheMode::Sqlite || self.mode == QueryCacheMode::Both {
            self.sqlite_put(&key, &self.model, &norm_q, &v).await?;
        }
        if self.mode == QueryCacheMode::Memory || self.mode == QueryCacheMode::Both {
            self.memory_put(&key, v.clone()).await;
        }

        Ok(v)
    }

    fn ensure_dim(&self, v: &[f32]) -> Result<()> {
        if v.len() != self.dim {
            return Err(anyhow!("embedding dim mismatch: got {}, expected {}", v.len(), self.dim));
        }
        Ok(())
    }

    async fn memory_get(&self, key: &str) -> Option<Vec<f32>> {
        let mut m = self.memory.lock().await;
        if let Some(v) = m.shift_remove(key) {
            // move-to-end
            m.insert(key.to_string(), v.clone());
            return Some(v);
        }
        None
    }

    async fn memory_put(&self, key: &str, v: Vec<f32>) {
        let mut m = self.memory.lock().await;
        m.shift_remove(key);
        m.insert(key.to_string(), v);

        while m.len() > self.max_items {
            m.shift_remove_index(0);
        }
    }

    async fn sqlite_get(&self, key: &str) -> Result<Option<Vec<f32>>> {
        let ttl_sec = self.ttl_sec;
        let now = chrono_now_unix();

        let db_path = self.db_path.clone();
        let key = key.to_string();

        // synchronous sqlite, but quick; do it inline
        let con = Connection::open(db_path)?;
        let mut stmt = con.prepare("SELECT embedding, created_at FROM embed_cache WHERE key = ?1")?;

        let row = stmt
            .query_row(params![key], |r| {
                let blob: Vec<u8> = r.get(0)?;
                let created_at: i64 = r.get(1)?;
                Ok((blob, created_at))
            })
            .optional()?;

        let Some((blob, created_at)) = row else {
            return Ok(None);
        };

        if ttl_sec > 0 && (now - created_at) as u64 > ttl_sec {
            // expired -> delete
            let _ = con.execute("DELETE FROM embed_cache WHERE key = ?1", params![key]);
            return Ok(None);
        }

        let v = decode_f32_blob(&blob)?;
        Ok(Some(v))
    }

    async fn sqlite_put(&self, key: &str, model: &str, query: &str, v: &[f32]) -> Result<()> {
        let db_path = self.db_path.clone();
        let key = key.to_string();
        let model = model.to_string();
        let query = query.to_string();
        let created_at = chrono_now_unix();

        let blob = encode_f32_blob(v);

        let con = Connection::open(db_path)?;
        con.execute(
            "INSERT OR REPLACE INTO embed_cache(key, model, query, embedding, created_at) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![key, model, query, blob, created_at],
        )?;
        Ok(())
    }
}

fn normalize_query(q: &str) -> String {
    // trim + collapse whitespace
    let mut out = String::new();
    let mut prev_space = false;

    for ch in q.trim().chars() {
        if ch.is_whitespace() {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(ch);
            prev_space = false;
        }
    }

    out
}

fn cache_key(model: &str, norm_query: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(model.as_bytes());
    hasher.update(b"\n");
    hasher.update(norm_query.as_bytes());
    let digest = hasher.finalize();
    hex::encode(digest)
}

fn encode_f32_blob(v: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(v.len() * 4);
    for &x in v {
        out.extend_from_slice(&x.to_le_bytes());
    }
    out
}

fn decode_f32_blob(blob: &[u8]) -> Result<Vec<f32>> {
    if blob.len() % 4 != 0 {
        return Err(anyhow!("invalid embedding blob length: {}", blob.len()));
    }
    let mut out = Vec::with_capacity(blob.len() / 4);
    for c in blob.chunks_exact(4) {
        out.push(f32::from_le_bytes([c[0], c[1], c[2], c[3]]));
    }
    Ok(out)
}

fn chrono_now_unix() -> i64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

// rusqlite OptionalRow helper
trait OptionalRow<T> {
    fn optional(self) -> Result<Option<T>>;
}
impl<T> OptionalRow<T> for rusqlite::Result<T> {
    fn optional(self) -> Result<Option<T>> {
        match self {
            Ok(v) => Ok(Some(v)),
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }
}
