mod cache;
mod config;
mod embed;
mod fts;
mod index;
mod mcp;
mod npy;

use std::io;
use anyhow::Result;
use tracing::info;

use crate::{cache::EmbeddingCache, config::Config, embed::Embedder, index::DocIndex, mcp::McpServer};

#[tokio::main]
async fn main() -> Result<()> {
    // 支持单独运行时读 .env；被 gateway spawn 时也没副作用
    dotenvy::dotenv().ok();

    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .with_writer(io::stderr)   // <-- 关键：日志去 stderr，不污染 MCP stdout
        .with_ansi(false)          // <-- 建议：避免 ANSI 控制符
        .init();

    // 忽略任何 argv（为了兼容 gateway 仍然会传一个 DOCS_MCP_SCRIPT 参数）
    let _ = std::env::args().skip(1).collect::<Vec<_>>();

    let cfg = Config::from_env()?;

    info!("docs-kb-mcp-rs starting...");
    info!("INDEX_DIR = {}", cfg.index_dir.display());

    let doc_index = DocIndex::load(&cfg)?;
    info!(
        "Index loaded: rows={} dim={} model={}",
        doc_index.rows(),
        doc_index.dim(),
        doc_index.embedding_model()
    );

    let embedder = Embedder::new(&cfg, doc_index.embedding_model())?;
    let cache = EmbeddingCache::new(&cfg, doc_index.dim())?;

    let server = McpServer::new(cfg, doc_index, embedder, cache);

    server.run_stdio().await?;

    Ok(())
}
