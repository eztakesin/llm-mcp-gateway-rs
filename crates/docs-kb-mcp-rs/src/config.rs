use std::path::{Path, PathBuf};

use anyhow::{anyhow, Context, Result};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EmbLoadMode {
    Auto,
    Memory,
    Mmap,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QueryCacheMode {
    Off,
    Memory,
    Sqlite,
    Both,
}

#[derive(Clone, Debug)]
pub struct Config {
    pub mcp_protocol_version: String,

    pub index_dir: PathBuf,
    pub db_path: PathBuf,
    pub emb_path: PathBuf,
    pub meta_path: PathBuf,

    pub openai_api_key: String,
    pub openai_base_url: String,

    pub emb_load_mode: EmbLoadMode,
    pub emb_auto_mmap_threshold_mb: u64,

    pub query_cache_mode: QueryCacheMode,
    pub query_cache_max_items: usize,
    pub query_cache_db_path: PathBuf,
    pub query_cache_ttl_sec: u64,

    /// lexical weight in combined scoring: score = vec + alpha_lex * lex
    pub alpha_lex: f32,
}

impl Config {
    pub fn from_env() -> Result<Self> {
        let mcp_protocol_version =
            std::env::var("MCP_PROTOCOL_VERSION").unwrap_or_else(|_| "2024-11-05".to_string());

        let index_dir = std::env::var("INDEX_DIR")
            .map(PathBuf::from)
            .context("INDEX_DIR is required")?;

        let index_dir = index_dir.expand_home();
        let index_dir = index_dir.canonicalize().unwrap_or(index_dir);

        let db_path = index_dir.join("index.sqlite");
        let emb_path = index_dir.join("embeddings.npy");
        let meta_path = index_dir.join("meta.json");

        if !db_path.exists() || !emb_path.exists() || !meta_path.exists() {
            return Err(anyhow!(
                "Index not found. Missing: {:?} or {:?} or {:?}",
                db_path,
                emb_path,
                meta_path
            ));
        }

        let openai_api_key = std::env::var("OPENAI_API_KEY").context("OPENAI_API_KEY is required")?;
        let openai_base_url =
            std::env::var("OPENAI_BASE_URL").unwrap_or_else(|_| "https://api.openai.com".to_string());

        let emb_load_mode = match std::env::var("DOCS_EMB_LOAD_MODE")
            .unwrap_or_else(|_| "auto".to_string())
            .trim()
            .to_ascii_lowercase()
            .as_str()
        {
            "auto" => EmbLoadMode::Auto,
            "memory" => EmbLoadMode::Memory,
            "mmap" => EmbLoadMode::Mmap,
            other => return Err(anyhow!("Invalid DOCS_EMB_LOAD_MODE: {}", other)),
        };

        let emb_auto_mmap_threshold_mb = std::env::var("DOCS_EMB_AUTO_MMAP_THRESHOLD_MB")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .unwrap_or(256);

        let query_cache_mode = match std::env::var("DOCS_QUERY_EMBED_CACHE")
            .unwrap_or_else(|_| "both".to_string())
            .trim()
            .to_ascii_lowercase()
            .as_str()
        {
            "off" => QueryCacheMode::Off,
            "memory" => QueryCacheMode::Memory,
            "sqlite" => QueryCacheMode::Sqlite,
            "both" => QueryCacheMode::Both,
            other => return Err(anyhow!("Invalid DOCS_QUERY_EMBED_CACHE: {}", other)),
        };

        let query_cache_max_items = std::env::var("DOCS_QUERY_EMBED_CACHE_MAX_ITEMS")
            .ok()
            .and_then(|v| v.trim().parse::<usize>().ok())
            .unwrap_or(2000);

        let query_cache_ttl_sec = std::env::var("DOCS_QUERY_EMBED_CACHE_TTL_SEC")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .unwrap_or(30 * 24 * 3600);

        let query_cache_db_path = std::env::var("DOCS_QUERY_EMBED_CACHE_DB")
            .ok()
            .map(PathBuf::from)
            .unwrap_or_else(|| index_dir.join("embed_cache.sqlite"));

        let alpha_lex = std::env::var("DOCS_LEXICAL_ALPHA")
            .ok()
            .and_then(|v| v.trim().parse::<f32>().ok())
            .unwrap_or(0.35);

        Ok(Self {
            mcp_protocol_version,

            index_dir,
            db_path,
            emb_path,
            meta_path,

            openai_api_key,
            openai_base_url,

            emb_load_mode,
            emb_auto_mmap_threshold_mb,

            query_cache_mode,
            query_cache_max_items,
            query_cache_db_path,
            query_cache_ttl_sec,

            alpha_lex,
        })
    }
}

trait ExpandHome {
    fn expand_home(&self) -> PathBuf;
}

impl ExpandHome for PathBuf {
    fn expand_home(&self) -> PathBuf {
        let s = self.to_string_lossy();
        if let Some(rest) = s.strip_prefix("~/") {
            if let Ok(home) = std::env::var("HOME") {
                return Path::new(&home).join(rest);
            }
        }
        self.clone()
    }
}
