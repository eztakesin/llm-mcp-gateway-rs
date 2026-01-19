use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

use serde_json::Value;

use crate::{config::Config, mcp::McpStdioClient, openai::OpenAiClient};

#[derive(Clone, Copy, Debug)]
pub enum ToolTarget {
    Docs,
    Oracle,
}

pub fn oracle_tool_allowlist() -> HashSet<String> {
    [
        "get_database_vendor_info",
        "search_tables_schema",
        "get_table_schema",
        "get_tables_schema",
        "get_table_constraints",
        "get_table_indexes",
        "get_related_tables",
        "get_dependent_objects",
        "get_pl_sql_objects",
        "get_object_source",
        "get_user_defined_types",
        "run_sql_query",
    ]
    .into_iter()
    .map(|s| s.to_string())
    .collect()
}

pub struct AppState {
    pub cfg: Config,
    pub oai: OpenAiClient,

    pub docs_mcp: Arc<McpStdioClient>,
    pub oracle_mcp: Arc<McpStdioClient>,

    pub tool_router: HashMap<String, ToolTarget>,
    pub mcp_function_tools: Vec<Value>,
}

impl AppState {
    pub fn new(
        cfg: Config,
        oai: OpenAiClient,
        docs_mcp: Arc<McpStdioClient>,
        oracle_mcp: Arc<McpStdioClient>,
        tool_router: HashMap<String, ToolTarget>,
        mcp_function_tools: Vec<Value>,
    ) -> Self {
        Self {
            cfg,
            oai,
            docs_mcp,
            oracle_mcp,
            tool_router,
            mcp_function_tools,
        }
    }
}
