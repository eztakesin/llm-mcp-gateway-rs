use std::collections::HashSet;

use serde_json::{json, Map, Value};

use crate::config::Config;

/// 对 web_search / web_search_preview* 工具做限制（allowed_domains / external_web_access）
pub fn apply_web_search_restrictions(tool: &Value, cfg: &Config) -> Value {
    let Some(obj) = tool.as_object() else {
        return tool.clone();
    };

    let ttype = obj.get("type").and_then(|v| v.as_str()).unwrap_or("").trim();
    if !ttype.starts_with("web_search") {
        return tool.clone();
    }

    let mut t = obj.clone();

    if !cfg.web_search_allowed_domains.is_empty() {
        let mut filters = t
            .get("filters")
            .and_then(|v| v.as_object())
            .cloned()
            .unwrap_or_else(Map::new);

        filters.insert(
            "allowed_domains".to_string(),
            Value::Array(cfg.web_search_allowed_domains.iter().map(|s| Value::String(s.clone())).collect()),
        );
        t.insert("filters".to_string(), Value::Object(filters));
    }

    if !cfg.web_search_external_web_access {
        t.insert("external_web_access".to_string(), Value::Bool(false));
    }

    Value::Object(t)
}

pub fn dedupe_tools(tools: Vec<Value>) -> Vec<Value> {
    let mut out = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    for t in tools {
        let Some(obj) = t.as_object() else {
            continue;
        };

        let tt = obj.get("type").and_then(|v| v.as_str()).unwrap_or("").trim();
        if tt.is_empty() {
            continue;
        }

        let key = if tt == "function" {
            let name = obj.get("name").and_then(|v| v.as_str()).unwrap_or("").trim();
            if name.is_empty() {
                continue;
            }
            format!("function:{}", name)
        } else {
            tt.to_string()
        };

        if seen.contains(&key) {
            continue;
        }
        seen.insert(key);
        out.push(Value::Object(obj.clone()));
    }

    out
}

pub fn merge_tools(req_tools: Option<&Value>, mcp_tools: &[Value], enable_mcp_tools: bool, cfg: &Config) -> Vec<Value> {
    let mut tools: Vec<Value> = Vec::new();

    if let Some(arr) = req_tools.and_then(|v| v.as_array()) {
        for t in arr {
            if t.is_object() {
                tools.push(apply_web_search_restrictions(t, cfg));
            }
        }
    }

    if enable_mcp_tools {
        tools.extend(mcp_tools.iter().cloned());
    }

    dedupe_tools(tools)
}

/// MCP list_tools 的工具 -> OpenAI Responses function tools
pub fn mcp_tools_to_responses_function_tools(tools: &[Value], allowlist: Option<&HashSet<String>>) -> Vec<Value> {
    let mut out = Vec::new();

    for t in tools {
        let Some(obj) = t.as_object() else { continue; };
        let Some(name) = obj.get("name").and_then(|v| v.as_str()) else { continue; };

        if let Some(allow) = allowlist {
            if !allow.contains(name) {
                continue;
            }
        }

        let desc = obj.get("description").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let params = obj.get("inputSchema").cloned().unwrap_or_else(|| json!({"type":"object","properties":{}}));

        out.push(json!({
            "type": "function",
            "name": name,
            "description": desc,
            "parameters": params
        }));
    }

    out
}
