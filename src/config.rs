use anyhow::{Context, Result};

#[derive(Clone, Debug)]
pub struct Config {
    // OpenAI
    pub openai_api_key: String,
    pub openai_base_url: String,
    pub upstream_model: String,
    pub upstream_models: Vec<String>,
    pub openai_timeout_sec: f64,

    // gateway behavior
    pub gateway_force_store: bool,
    pub gateway_stream_mode: String,      // auto|compat|proxy
    pub gateway_compat_streaming: String, // buffered|live (this version uses buffered)
    pub stateful_prefer_prev_id: bool,

    // CORS/PNA
    pub cors_allow_origins: Vec<String>,
    pub cors_allow_credentials: bool,

    // MCP protocol
    pub mcp_protocol_version: String,

    // MCP servers
    pub docs_mcp_py: String,
    pub docs_mcp_script: String,
    pub docs_index_dir: String,

    pub oracle_mcp_uv: String,
    pub oracle_mcp_dir: String,
    pub tns_admin: String,
    pub oracle_connection_string: String,
    pub read_only_mode: String,
    pub cache_dir: String,

    // tool loop
    pub max_tool_loops: usize,
    pub max_tool_errors: usize,
    pub max_same_tool_calls: usize,

    // tool output
    pub tool_output_max_chars: usize,

    // sql guardrails
    pub sql_max_rows: i64,
    pub sql_max_chars: usize,

    // buffered compat keepalive interval
    pub sse_keepalive_sec: f64,

    // optional web_search restrictions
    pub web_search_allowed_domains: Vec<String>,
    pub web_search_external_web_access: bool,

    // server
    pub bind_addr: String,
}

impl Config {
    pub fn from_env() -> Result<Self> {
        let openai_api_key = std::env::var("OPENAI_API_KEY").context("OPENAI_API_KEY is required")?;
        let upstream_model = std::env::var("UPSTREAM_MODEL").unwrap_or_else(|_| "gpt-5.2".to_string());

        let mut upstream_models = parse_csv_env("UPSTREAM_MODELS");
        if upstream_models.is_empty() {
            upstream_models.push(upstream_model.clone());
        }

        Ok(Self {
            openai_api_key,
            openai_base_url: std::env::var("OPENAI_BASE_URL").unwrap_or_else(|_| "https://api.openai.com".to_string()),
            upstream_model,
            upstream_models,
            openai_timeout_sec: parse_f64_env("OPENAI_TIMEOUT_SEC", 1200.0),

            gateway_force_store: parse_bool_env("GATEWAY_FORCE_STORE", true),
            gateway_stream_mode: std::env::var("GATEWAY_STREAM_MODE").unwrap_or_else(|_| "auto".to_string()),
            gateway_compat_streaming: std::env::var("GATEWAY_COMPAT_STREAMING").unwrap_or_else(|_| "buffered".to_string()),
            stateful_prefer_prev_id: parse_bool_env("GATEWAY_STATEFUL_PREFER_PREVIOUS_RESPONSE_ID", true),

            cors_allow_origins: parse_origins_env("CORS_ALLOW_ORIGINS"),
            cors_allow_credentials: parse_bool_env("CORS_ALLOW_CREDENTIALS", false),

            mcp_protocol_version: std::env::var("MCP_PROTOCOL_VERSION").unwrap_or_else(|_| "2024-11-05".to_string()),

            docs_mcp_py: std::env::var("DOCS_MCP_PY").context("DOCS_MCP_PY is required")?,
            docs_mcp_script: std::env::var("DOCS_MCP_SCRIPT").context("DOCS_MCP_SCRIPT is required")?,
            docs_index_dir: std::env::var("DOCS_INDEX_DIR").context("DOCS_INDEX_DIR is required")?,

            oracle_mcp_uv: std::env::var("ORACLE_MCP_UV").unwrap_or_else(|_| "uv".to_string()),
            oracle_mcp_dir: std::env::var("ORACLE_MCP_DIR").context("ORACLE_MCP_DIR is required")?,
            tns_admin: std::env::var("TNS_ADMIN").context("TNS_ADMIN is required")?,
            oracle_connection_string: std::env::var("ORACLE_CONNECTION_STRING").context("ORACLE_CONNECTION_STRING is required")?,
            read_only_mode: std::env::var("READ_ONLY_MODE").unwrap_or_else(|_| "1".to_string()),
            cache_dir: std::env::var("CACHE_DIR").unwrap_or_else(|_| {
                let home = std::env::var("HOME").unwrap_or_else(|_| ".".to_string());
                format!("{}/.cache/oracle-mcp-server", home)
            }),

            max_tool_loops: parse_usize_env("MAX_TOOL_LOOPS", 120),
            max_tool_errors: parse_usize_env("MAX_TOOL_ERRORS", 32),
            max_same_tool_calls: parse_usize_env("MAX_SAME_TOOL_CALLS", 12),

            tool_output_max_chars: parse_usize_env("TOOL_OUTPUT_MAX_CHARS", 240_000),

            sql_max_rows: parse_i64_env("SQL_MAX_ROWS", 200),
            sql_max_chars: parse_usize_env("SQL_MAX_CHARS", 80_000),

            sse_keepalive_sec: parse_f64_env("SSE_KEEPALIVE_SEC", 5.0),

            web_search_allowed_domains: parse_csv_env("WEB_SEARCH_ALLOWED_DOMAINS"),
            web_search_external_web_access: parse_bool_env("WEB_SEARCH_EXTERNAL_WEB_ACCESS", true),

            bind_addr: std::env::var("BIND_ADDR").unwrap_or_else(|_| "0.0.0.0:8000".to_string()),
        })
    }
}

fn parse_bool_env(name: &str, default: bool) -> bool {
    match std::env::var(name) {
        Ok(v) => {
            let s = v.trim();
            !(s.is_empty() || s == "0" || s.eq_ignore_ascii_case("false") || s.eq_ignore_ascii_case("no"))
        }
        Err(_) => default,
    }
}

fn parse_i64_env(name: &str, default: i64) -> i64 {
    std::env::var(name)
        .ok()
        .and_then(|v| v.trim().parse::<i64>().ok())
        .unwrap_or(default)
}

fn parse_usize_env(name: &str, default: usize) -> usize {
    std::env::var(name)
        .ok()
        .and_then(|v| v.trim().parse::<usize>().ok())
        .unwrap_or(default)
}

fn parse_f64_env(name: &str, default: f64) -> f64 {
    std::env::var(name)
        .ok()
        .and_then(|v| v.trim().parse::<f64>().ok())
        .unwrap_or(default)
}

fn parse_csv_env(name: &str) -> Vec<String> {
    let raw = std::env::var(name).unwrap_or_default();
    raw.split(',')
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .collect()
}

fn parse_origins_env(name: &str) -> Vec<String> {
    let raw = std::env::var(name).unwrap_or_default();
    raw.split(',')
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(|s| s.trim_matches('"').trim_matches('\'').trim_end_matches('/').to_string())
        .collect()
}
