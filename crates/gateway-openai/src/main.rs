mod compat;
mod config;
mod http;
mod mcp;
mod openai;
mod state;
mod toolloop;
mod util;

use std::{collections::HashMap, net::SocketAddr, sync::Arc};

use anyhow::{Context, Result};
use tracing::info;

use crate::{
    config::Config,
    mcp::McpStdioClient,
    openai::OpenAiClient,
    state::{oracle_tool_allowlist, AppState, ToolTarget},
    util::tools::mcp_tools_to_responses_function_tools,
};

#[tokio::main]
async fn main() -> Result<()> {
    dotenvy::dotenv().ok();

    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();

    let cfg = Config::from_env()?;
    let oai = OpenAiClient::new(&cfg)?;

    // ---- Spawn MCP servers (stdio) ----

    // docs MCP
    let mut docs_env: HashMap<String, String> = std::env::vars().collect();
    docs_env.insert("INDEX_DIR".to_string(), cfg.index_dir.clone());

    let docs_mcp = McpStdioClient::spawn(
        "docs-mcp",
        cfg.mcp_protocol_version.clone(),
        cfg.docs_mcp_command.clone(),
        cfg.docs_mcp_args.clone(),
        docs_env,
        vec![],
    )
    .await
    .context("failed to start docs MCP server")?;

    // oracle MCP
    let mut oracle_env: HashMap<String, String> = std::env::vars().collect();
    oracle_env.insert("TNS_ADMIN".to_string(), cfg.tns_admin.clone());
    oracle_env.insert("ORACLE_CONNECTION_STRING".to_string(), cfg.oracle_connection_string.clone());
    oracle_env.insert("READ_ONLY_MODE".to_string(), cfg.oracle_read_only_mode.clone());
    oracle_env.insert("CACHE_DIR".to_string(), cfg.oracle_cache_dir.clone());


    let oracle_mcp = McpStdioClient::spawn(
        "oracle-mcp",
        cfg.mcp_protocol_version.clone(),
        cfg.oracle_mcp_command.clone(),
        vec![
            "--directory".to_string(),
            cfg.oracle_mcp_dir.clone(),
            "run".to_string(),
            "main.py".to_string(),
        ],
        oracle_env,
        vec!["VIRTUAL_ENV".to_string(), "UV_PROJECT_ENVIRONMENT".to_string()],
    )
    .await
    .context("failed to start oracle MCP server")?;

    // ---- Build tool router + function tools list ----

    let oracle_allow = oracle_tool_allowlist();

    let docs_tools = docs_mcp.tools_snapshot().await;
    let oracle_tools = oracle_mcp.tools_snapshot().await;

    let mut tool_router: HashMap<String, ToolTarget> = HashMap::new();

    for t in &docs_tools {
        if let Some(name) = t.get("name").and_then(|v| v.as_str()) {
            tool_router.insert(name.to_string(), ToolTarget::Docs);
        }
    }
    for t in &oracle_tools {
        if let Some(name) = t.get("name").and_then(|v| v.as_str()) {
            if oracle_allow.contains(name) {
                tool_router.insert(name.to_string(), ToolTarget::Oracle);
            }
        }
    }

    // MCP -> OpenAI Responses function tools
    let mut mcp_function_tools = Vec::new();
    mcp_function_tools.extend(mcp_tools_to_responses_function_tools(&docs_tools, None));
    let mut oracle_fn_tools = mcp_tools_to_responses_function_tools(&oracle_tools, Some(&oracle_allow));

    // Strengthen run_sql_query description (same as your Python)
    for tool in oracle_fn_tools.iter_mut() {
        if tool.get("type").and_then(|v| v.as_str()) == Some("function")
            && tool.get("name").and_then(|v| v.as_str()) == Some("run_sql_query")
        {
            let desc = tool
                .get("description")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();

            let extra = format!(
                "\n\n[Gateway constraints]\n\
                 - Only a SINGLE SELECT/WITH statement is allowed.\n\
                 - Do NOT use PL/SQL (BEGIN/END), EXECUTE, DESC, DBMS_*.\n\
                 - Results are capped to ROWNUM <= {}.\n",
                cfg.sql_max_rows
            );

            if let Some(obj) = tool.as_object_mut() {
                obj.insert("description".to_string(), serde_json::Value::String(format!("{desc}{extra}")));
            }
        }
    }

    mcp_function_tools.extend(oracle_fn_tools);

    let state = Arc::new(AppState::new(
        cfg.clone(),
        oai.clone(),
        docs_mcp.clone(),
        oracle_mcp.clone(),
        tool_router,
        mcp_function_tools,
    ));

    let app = http::router(state.clone());

    let addr: SocketAddr = cfg.bind_addr.parse().context("invalid BIND_ADDR")?;
    info!("apex-gateway-rs listening on {}", addr);

    let listener = tokio::net::TcpListener::bind(addr).await?;
    axum::serve(listener, app)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await?;

    // shutdown MCP servers
    docs_mcp.close().await;
    oracle_mcp.close().await;

    Ok(())
}
