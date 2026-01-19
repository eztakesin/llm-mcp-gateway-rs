use std::{collections::HashMap, sync::Arc};

use serde_json::{json, Map, Value};
use uuid::Uuid;

use crate::{
    openai::{request::filter_responses_create_body, OpenAiHttpError},
    state::{AppState, ToolTarget},
    util::{
        json::now_ts,
        sanitize::{pick_last_user_message, sanitize_responses_input},
        sql::sanitize_select_sql,
        tools::merge_tools,
    },
};

fn extract_function_calls(resp: &Value) -> Vec<Value> {
    resp.get("output")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter(|it| it.get("type").and_then(|t| t.as_str()) == Some("function_call"))
                .cloned()
                .collect()
        })
        .unwrap_or_default()
}

fn canonicalize_json(v: &Value) -> Value {
    match v {
        Value::Array(arr) => Value::Array(arr.iter().map(canonicalize_json).collect()),
        Value::Object(map) => {
            let mut keys: Vec<String> = map.keys().cloned().collect();
            keys.sort();

            let mut out = Map::new();
            for k in keys {
                if let Some(val) = map.get(&k) {
                    out.insert(k, canonicalize_json(val));
                }
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

fn tool_sig(name: &str, args_json: &str) -> String {
    // Normalize JSON keys order to make loop detection robust.
    if let Ok(v) = serde_json::from_str::<Value>(args_json) {
        let canon = canonicalize_json(&v);
        if let Ok(s) = serde_json::to_string(&canon) {
            return format!("{}:{}", name, s);
        }
    }
    format!("{}:{}", name, args_json.trim())
}

fn looks_like_tool_error(out: &str) -> bool {
    if out.contains("ORA-") {
        return true;
    }
    if let Ok(v) = serde_json::from_str::<Value>(out) {
        if v.get("error").is_some() {
            return true;
        }
    }
    false
}

fn local_completed_response(model: &str, text: &str) -> Value {
    json!({
        "id": format!("resp-local-{}", Uuid::new_v4().simple()),
        "object": "response",
        "created_at": now_ts(),
        "status": "completed",
        "model": model,
        "store": true,
        "output": [{
            "type": "message",
            "role": "assistant",
            "id": format!("msg-local-{}", Uuid::new_v4().simple()),
            "status": "completed",
            "content": [{
                "type": "output_text",
                "text": text,
                "annotations": []
            }]
        }]
    })
}

fn mcp_result_to_output(result: &Value, max_chars: usize) -> String {
    // MCP CallToolResult shape is typically:
    // { content: [{ type: "text", text: "..." }, ...] }
    if let Some(content) = result.get("content").and_then(|v| v.as_array()) {
        let mut parts: Vec<String> = Vec::new();
        for c in content {
            if let Some(text) = c.get("text").and_then(|v| v.as_str()) {
                parts.push(text.to_string());
            } else {
                parts.push(c.to_string());
            }
        }

        let mut joined = parts.join("\n").trim().to_string();
        if joined.len() > max_chars {
            joined.truncate(max_chars);
            joined.push_str("\n... (truncated)");
        }

        // If it looks like JSON, normalize it to compact JSON
        if let Ok(v) = serde_json::from_str::<Value>(&joined) {
            if let Ok(s) = serde_json::to_string(&v) {
                return s;
            }
        }

        return joined;
    }

    // fallback
    let mut s = json!({ "result": result.to_string() }).to_string();
    if s.len() > max_chars {
        s.truncate(max_chars);
        s.push_str("\n... (truncated)");
    }
    s
}

async fn call_mcp_tool_output(state: Arc<AppState>, name: &str, mut args: Value) -> String {
    let target = match state.tool_router.get(name).copied() {
        Some(t) => t,
        None => return json!({"error":"tool_not_allowed_or_not_found","tool": name}).to_string(),
    };

    if !args.is_object() {
        args = Value::Object(Map::new());
    }

    // run_sql_query guardrail
    if name == "run_sql_query" {
           let raw_sql = args
            .get("query")
            .and_then(|v| v.as_str())
            .or_else(|| args.get("sql").and_then(|v| v.as_str()))
            .or_else(|| args.get("statement").and_then(|v| v.as_str()));

        let Some(raw_sql) = raw_sql else {
            return json!({
                "error":"invalid_sql_for_run_sql_query",
                "message":"run_sql_query requires 'query' (or 'sql'/'statement') field"
            })
            .to_string();
        };

        match sanitize_select_sql(raw_sql, state.cfg.sql_max_rows, state.cfg.sql_max_chars) {
            Ok(safe_sql) => {
                let obj = args.as_object_mut().unwrap();

                if obj.contains_key("query") {
                    obj.insert("query".to_string(), Value::String(safe_sql));
                } else if obj.contains_key("sql") {
                    obj.insert("sql".to_string(), Value::String(safe_sql));
                } else if obj.contains_key("statement") {
                    obj.insert("statement".to_string(), Value::String(safe_sql));
                } else {
                    obj.insert("query".to_string(), Value::String(safe_sql));
                }
            }
            Err(e) => {
                let preview = raw_sql.chars().take(300).collect::<String>().replace('\n', "\\n");
                return json!({
                    "error":"invalid_sql_for_run_sql_query",
                    "message": e.to_string(),
                    "received_sql_preview": preview
                })
                .to_string();
            }
        }
    }

    let client = match target {
        ToolTarget::Docs => state.docs_mcp.clone(),
        ToolTarget::Oracle => state.oracle_mcp.clone(),
    };

    match client.call_tool(name, args).await {
        Ok(result) => mcp_result_to_output(&result, state.cfg.tool_output_max_chars),
        Err(e) => json!({"error":"mcp_call_failed","tool": name, "message": e.to_string()}).to_string(),
    }
}

pub async fn run_nonstream(state: Arc<AppState>, request_body: Value, enable_mcp_tools: bool) -> Result<Value, OpenAiHttpError> {
    let model = request_body
        .get("model")
        .and_then(|v| v.as_str())
        .unwrap_or(&state.cfg.upstream_model)
        .to_string();

    // sanitize + allowlist
    let mut base_req = filter_responses_create_body(&request_body);

    // FIX: avoid borrow issues by ensuring it's an object *before* taking a mutable ref
    if !base_req.is_object() {
        base_req = Value::Object(Map::new());
    }
    let base_obj = base_req.as_object_mut().unwrap();

    // store true
    if state.cfg.gateway_force_store {
        base_obj.insert("store".to_string(), Value::Bool(true));
    }

    // input sanitization
    let full_input = sanitize_responses_input(base_obj.get("input").unwrap_or(&Value::String("".to_string())));
    base_obj.insert("input".to_string(), Value::Array(full_input.clone()));

    // merge tools (request tools + MCP function tools)
    let merged_tools = merge_tools(base_obj.get("tools"), &state.mcp_function_tools, enable_mcp_tools, &state.cfg);
    base_obj.insert("tools".to_string(), Value::Array(merged_tools));

    // tool choice default
    if !base_obj.contains_key("tool_choice") {
        base_obj.insert("tool_choice".to_string(), Value::String("auto".to_string()));
    }

    // streaming handled by gateway (this is non-stream)
    base_obj.insert("stream".to_string(), Value::Bool(false));

    // stateful optimization: if previous_response_id present, send only last user message
    if state.cfg.stateful_prefer_prev_id {
        if base_obj.get("previous_response_id").and_then(|v| v.as_str()).is_some() {
            let last = pick_last_user_message(&full_input);
            base_obj.insert("input".to_string(), Value::Array(last));
        }
    }

    // First call (with retry if previous_response_id invalid)
    let mut resp = match state.oai.responses_create_json(&base_req).await {
        Ok(r) => r,
        Err(e) => {
            if e.is_previous_response_not_found() {
                let obj = base_req.as_object_mut().unwrap();
                obj.remove("previous_response_id");
                obj.insert("input".to_string(), Value::Array(full_input.clone()));
                state.oai.responses_create_json(&base_req).await?
            } else {
                return Err(e);
            }
        }
    };

    let mut tool_errors = 0usize;
    let mut last_tool_error: Option<String> = None;
    let mut call_counts: HashMap<String, usize> = HashMap::new();

    for _ in 0..state.cfg.max_tool_loops.min(200).max(1) {
        let calls = extract_function_calls(&resp);
        if calls.is_empty() {
            return Ok(resp);
        }

        let mut tool_outputs: Vec<Value> = Vec::new();

        for call in calls {
            let name = call.get("name").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let call_id = call.get("call_id").and_then(|v| v.as_str()).unwrap_or("").to_string();

            // arguments should be a string, but tolerate other shapes
            let args_json = call
                .get("arguments")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
                .unwrap_or_else(|| call.get("arguments").cloned().unwrap_or(Value::String("{}".to_string())).to_string());

            let sig = tool_sig(&name, &args_json);
            let c = call_counts.entry(sig).or_insert(0);
            *c += 1;

            if *c > state.cfg.max_same_tool_calls {
                return Ok(local_completed_response(
                    &model,
                    &format!(
                        "检测到模型重复调用同一工具且参数不变，疑似陷入循环，已中止。\n重复调用：{}\n参数：{}\n",
                        name, args_json
                    ),
                ));
            }

            let args_val: Value = serde_json::from_str(&args_json).unwrap_or_else(|_| Value::Object(Map::new()));

            let out = if enable_mcp_tools {
                call_mcp_tool_output(state.clone(), &name, args_val).await
            } else {
                json!({"error":"mcp_tools_disabled_for_this_request","tool": name}).to_string()
            };

            if looks_like_tool_error(&out) {
                tool_errors += 1;
                last_tool_error = Some(out.clone());
            }

            tool_outputs.push(json!({
                "type": "function_call_output",
                "call_id": call_id,
                "output": out
            }));

            if tool_errors >= state.cfg.max_tool_errors {
                return Ok(local_completed_response(
                    &model,
                    &format!(
                        "由于工具调用累计失败次数过多，已提前中止。\n最后一次工具错误：\n{}",
                        last_tool_error.unwrap_or_default()
                    ),
                ));
            }
        }

        let prev_id = resp.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();

        // next request: continue from the stored previous response
        let mut next_req = base_req.clone();

        // Ensure object (should be)
        if !next_req.is_object() {
            next_req = Value::Object(Map::new());
        }
        let next_obj = next_req.as_object_mut().unwrap();

        next_obj.insert("input".to_string(), Value::Array(tool_outputs));
        next_obj.insert("previous_response_id".to_string(), Value::String(prev_id));
        next_obj.insert("stream".to_string(), Value::Bool(false));

        resp = state.oai.responses_create_json(&next_req).await?;
    }

    Ok(local_completed_response(&model, "Tool loop exceeded max iterations."))
}
