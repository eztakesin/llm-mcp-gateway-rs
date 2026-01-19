use anyhow::{anyhow, Context, Result};
use serde_json::Value;

#[derive(Clone, Debug)]
pub struct Config {
    // ---- OpenAI (gateway upstream) ----
    pub openai_api_key: String,
    pub openai_base_url: String,
    pub upstream_model: String,
    pub upstream_models: Vec<String>,
    pub openai_timeout_sec: f64,

    // ---- gateway behavior ----
    pub gateway_force_store: bool,
    pub gateway_stream_mode: String,        // auto|compat|proxy
    pub gateway_compat_streaming: String,   // buffered|live
    pub stateful_prefer_prev_id: bool,
    pub sse_keepalive_sec: f64,

    // ---- CORS/PNA ----
    pub cors_allow_origins: Vec<String>,
    pub cors_allow_credentials: bool,

    // ---- MCP protocol ----
    pub mcp_protocol_version: String,

    // ---- Shared index dir ----
    pub index_dir: String,

    // ---- Docs MCP server (spawned by gateway) ----
    pub docs_mcp_command: String,
    pub docs_mcp_args: Vec<String>,

    // ---- Oracle MCP server (spawned by gateway) ----
    pub oracle_mcp_command: String, // formerly ORACLE_MCP_UV
    pub oracle_mcp_dir: String,
    pub tns_admin: String,
    pub oracle_connection_string: String,

    // NOTE: these are values coming from env (we will pass them to oracle server as READ_ONLY_MODE/CACHE_DIR)
    pub oracle_read_only_mode: String,
    pub oracle_cache_dir: String,

    // ---- tool loop ----
    pub max_tool_loops: usize,
    pub max_tool_errors: usize,
    pub max_same_tool_calls: usize,

    // ---- tool output ----
    pub tool_output_max_chars: usize,

    // ---- sql guardrails ----
    pub sql_max_rows: i64,
    pub sql_max_chars: usize,

    // ---- optional web_search restrictions ----
    pub web_search_allowed_domains: Vec<String>,
    pub web_search_external_web_access: bool,

    // ---- server ----
    pub bind_addr: String,
}

impl Config {
    pub fn from_env() -> Result<Self> {
        let openai_api_key = env_required_any(&["OPENAI_API_KEY"])?;

        let openai_base_url = std::env::var("OPENAI_BASE_URL").unwrap_or_else(|_| "https://api.openai.com".to_string());

        let upstream_model = std::env::var("UPSTREAM_MODEL").unwrap_or_else(|_| "gpt-5.2".to_string());
        let upstream_models = {
            let mut ms = parse_csv_env("UPSTREAM_MODELS");
            if ms.is_empty() {
                ms.push(upstream_model.clone());
            }
            ms
        };

        let openai_timeout_sec = parse_f64_env("OPENAI_TIMEOUT_SEC", 1200.0);

        let gateway_force_store = parse_bool_env("GATEWAY_FORCE_STORE", true);
        let gateway_stream_mode = std::env::var("GATEWAY_STREAM_MODE").unwrap_or_else(|_| "auto".to_string());
        let gateway_compat_streaming = std::env::var("GATEWAY_COMPAT_STREAMING").unwrap_or_else(|_| "buffered".to_string());
        let stateful_prefer_prev_id = parse_bool_env("GATEWAY_STATEFUL_PREFER_PREVIOUS_RESPONSE_ID", true);
        let sse_keepalive_sec = parse_f64_env("SSE_KEEPALIVE_SEC", 5.0);

        let cors_allow_origins = parse_origins_env("CORS_ALLOW_ORIGINS");
        let cors_allow_credentials = parse_bool_env("CORS_ALLOW_CREDENTIALS", false);

        let mcp_protocol_version = std::env::var("MCP_PROTOCOL_VERSION").unwrap_or_else(|_| "2024-11-05".to_string());

        // Index dir: prefer INDEX_DIR, fallback DOCS_INDEX_DIR (deprecated)
        let index_dir = env_required_any(&["INDEX_DIR", "DOCS_INDEX_DIR"])?;

        // Docs MCP command: new DOCS_MCP_COMMAND, fallback DOCS_MCP_PY (deprecated)
        let docs_mcp_command = env_required_any(&["DOCS_MCP_COMMAND", "DOCS_MCP_PY"])?;

        // Docs MCP args: prefer DOCS_MCP_ARGS_JSON; fallback DOCS_MCP_SCRIPT if set and not "ignored"
        let docs_mcp_args = match std::env::var("DOCS_MCP_ARGS_JSON") {
            Ok(v) => parse_json_string_array(&v).context("Invalid DOCS_MCP_ARGS_JSON (must be JSON array of strings)")?,
            Err(_) => {
                let script = std::env::var("DOCS_MCP_SCRIPT").ok();
                match script.as_deref() {
                    None => vec![],
                    Some(s) if s.trim().is_empty() => vec![],
                    Some(s) if s.trim().eq_ignore_ascii_case("ignored") => vec![],
                    Some(s) => vec![s.to_string()],
                }
            }
        };

        // Oracle MCP command: new ORACLE_MCP_COMMAND, fallback ORACLE_MCP_UV, default "uv"
        let oracle_mcp_command = std::env::var("ORACLE_MCP_COMMAND")
            .or_else(|_| std::env::var("ORACLE_MCP_UV"))
            .unwrap_or_else(|_| "uv".to_string());

        let oracle_mcp_dir = env_required_any(&["ORACLE_MCP_DIR"])?;
        let tns_admin = env_required_any(&["TNS_ADMIN"])?;
        let oracle_connection_string = env_required_any(&["ORACLE_CONNECTION_STRING"])?;

        // Namespaced env (preferred) + fallback to legacy names
        let oracle_read_only_mode = std::env::var("ORACLE_READ_ONLY_MODE")
            .or_else(|_| std::env::var("READ_ONLY_MODE"))
            .unwrap_or_else(|_| "1".to_string());

        let oracle_cache_dir = std::env::var("ORACLE_CACHE_DIR")
            .or_else(|_| std::env::var("CACHE_DIR"))
            .unwrap_or_else(|_| {
                let home = std::env::var("HOME").unwrap_or_else(|_| ".".to_string());
                format!("{}/.cache/oracle-mcp-server", home)
            });

        let max_tool_loops = parse_usize_env("MAX_TOOL_LOOPS", 120);
        let max_tool_errors = parse_usize_env("MAX_TOOL_ERRORS", 24);
        let max_same_tool_calls = parse_usize_env("MAX_SAME_TOOL_CALLS", 12);

        let tool_output_max_chars = parse_usize_env("TOOL_OUTPUT_MAX_CHARS", 240_000);

        let sql_max_rows = parse_i64_env("SQL_MAX_ROWS", 200);
        let sql_max_chars = parse_usize_env("SQL_MAX_CHARS", 80_000);

        let web_search_allowed_domains = parse_csv_env("WEB_SEARCH_ALLOWED_DOMAINS");
        let web_search_external_web_access = parse_bool_env("WEB_SEARCH_EXTERNAL_WEB_ACCESS", true);

        let bind_addr = std::env::var("BIND_ADDR").unwrap_or_else(|_| "0.0.0.0:8000".to_string());

        Ok(Self {
            openai_api_key,
            openai_base_url,
            upstream_model,
            upstream_models,
            openai_timeout_sec,

            gateway_force_store,
            gateway_stream_mode,
            gateway_compat_streaming,
            stateful_prefer_prev_id,
            sse_keepalive_sec,

            cors_allow_origins,
            cors_allow_credentials,

            mcp_protocol_version,

            index_dir,

            docs_mcp_command,
            docs_mcp_args,

            oracle_mcp_command,
            oracle_mcp_dir,
            tns_admin,
            oracle_connection_string,
            oracle_read_only_mode,
            oracle_cache_dir,

            max_tool_loops,
            max_tool_errors,
            max_same_tool_calls,

            tool_output_max_chars,

            sql_max_rows,
            sql_max_chars,

            web_search_allowed_domains,
            web_search_external_web_access,

            bind_addr,
        })
    }
}

fn env_required_any(keys: &[&str]) -> Result<String> {
    for k in keys {
        if let Ok(v) = std::env::var(k) {
            let s = v.trim();
            if !s.is_empty() {
                return Ok(s.to_string());
            }
        }
    }
    Err(anyhow!("Missing required env (any of): {}", keys.join(", ")))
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

fn parse_json_string_array(s: &str) -> Result<Vec<String>> {
    let v: Value = serde_json::from_str(s)?;
    let arr = v.as_array().ok_or_else(|| anyhow!("expected JSON array"))?;

    let mut out = Vec::with_capacity(arr.len());
    for x in arr {
        let ss = x.as_str().ok_or_else(|| anyhow!("expected string element in JSON array"))?;
        out.push(ss.to_string());
    }
    Ok(out)
}
