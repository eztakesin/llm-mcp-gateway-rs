use anyhow::{anyhow, Result};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, BufWriter};

use crate::{cache::EmbeddingCache, config::Config, embed::Embedder, index::DocIndex};

pub struct McpServer {
    cfg: Config,
    index: DocIndex,
    embedder: Embedder,
    cache: tokio::sync::Mutex<EmbeddingCache>,
}

impl McpServer {
    pub fn new(cfg: Config, index: DocIndex, embedder: Embedder, cache: EmbeddingCache) -> Self {
        Self {
            cfg,
            index,
            embedder,
            cache: tokio::sync::Mutex::new(cache),
        }
    }

    pub async fn run_stdio(self) -> Result<()> {
        let stdin = tokio::io::stdin();
        let stdout = tokio::io::stdout();

        let mut lines = BufReader::new(stdin).lines();
        let mut out = BufWriter::new(stdout);

        while let Some(line) = lines.next_line().await? {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }

            let msg: Value = match serde_json::from_str(line) {
                Ok(v) => v,
                Err(e) => {
                    // IMPORTANT: don't print to stdout; that breaks the protocol
                    tracing::warn!("invalid json line ignored: {}", e);
                    continue;
                }
            };

            let id = msg.get("id").cloned();
            let method = msg.get("method").and_then(|v| v.as_str()).unwrap_or("");

            // notifications have no id -> ignore
            let Some(idv) = id else {
                continue;
            };

            let resp = match self.handle_request(method, msg.get("params")).await {
                Ok(res) => json!({
                    "jsonrpc": "2.0",
                    "id": idv,
                    "result": res
                }),
                Err(e) => json!({
                    "jsonrpc": "2.0",
                    "id": idv,
                    "error": {
                        "code": -32000,
                        "message": e.to_string()
                    }
                }),
            };

            let s = serde_json::to_string(&resp)?;
            out.write_all(s.as_bytes()).await?;
            out.write_all(b"\n").await?;
            out.flush().await?;
        }

        Ok(())
    }

    async fn handle_request(&self, method: &str, params: Option<&Value>) -> Result<Value> {
        match method {
            "initialize" => Ok(json!({
                "protocolVersion": self.cfg.mcp_protocol_version,
                "capabilities": { "tools": {} },
                "serverInfo": { "name": "docs-kb-mcp-rs", "version": "0.1.0" }
            })),

            "notifications/initialized" => Ok(json!({})),

            "tools/list" => Ok(json!({
                "tools": [
                    {
                        "name": "docs_list_sources",
                        "description": "List indexed sources (files) so the agent can know what information is available.",
                        "inputSchema": {
                            "type": "object",
                            "properties": {
                                "limit": { "type": "integer", "minimum": 1, "maximum": 2000, "default": 200 }
                            }
                        }
                    },
                    {
                        "name": "docs_search",
                        "description": "Search across local docs and return top-k chunks with citations (hybrid: vector + SQLite FTS5).",
                        "inputSchema": {
                            "type": "object",
                            "properties": {
                                "query": { "type": "string" },
                                "top_k": { "type": "integer", "minimum": 1, "maximum": 20, "default": 8 }
                            },
                            "required": ["query"]
                        }
                    },
                    {
                        "name": "docs_get_chunk",
                        "description": "Return full chunk text by chunk_id.",
                        "inputSchema": {
                            "type": "object",
                            "properties": {
                                "chunk_id": { "type": "string" }
                            },
                            "required": ["chunk_id"]
                        }
                    }
                ]
            })),

            "tools/call" => {
                let Some(p) = params else {
                    return Err(anyhow!("tools/call missing params"));
                };

                let name = p.get("name").and_then(|v| v.as_str()).unwrap_or("");
                let arguments = p.get("arguments").cloned().unwrap_or(json!({}));

                let out_obj = match name {
                    "docs_list_sources" => {
                        let limit = arguments.get("limit").and_then(|v| v.as_i64()).unwrap_or(200);
                        self.index.docs_list_sources(limit)?
                    }

                    "docs_get_chunk" => {
                        let chunk_id = arguments.get("chunk_id").and_then(|v| v.as_str()).unwrap_or("");
                        self.index.docs_get_chunk(chunk_id)?
                    }

                    "docs_search" => {
                        let query = arguments.get("query").and_then(|v| v.as_str()).unwrap_or("").to_string();
                        let top_k = arguments.get("top_k").and_then(|v| v.as_i64()).unwrap_or(8);

                        let qv = {
                            let mut cache = self.cache.lock().await;
                            cache
                                .get_or_embed(&self.embedder, self.index.embedding_model(), &query)
                                .await?
                        };

                        self.index.docs_search_with_qv(&query, top_k, &qv)?
                    }

                    _ => json!({"error":"tool_not_found","tool": name}),
                };

                // Return as MCP CallToolResult: content=[{type:text,text:<json>}]
                let text = serde_json::to_string(&out_obj)?;
                Ok(json!({
                    "content": [
                        { "type": "text", "text": text }
                    ]
                }))
            }

            _ => Err(anyhow!("method not found: {}", method)),
        }
    }
}
