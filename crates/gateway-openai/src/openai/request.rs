use std::collections::HashSet;

use once_cell::sync::Lazy;
use serde_json::{Map, Value};

use crate::{
    config::Config,
    util::{sanitize::sanitize_responses_input, tools::apply_web_search_restrictions},
};

static RESPONSES_CREATE_KEYS: Lazy<HashSet<&'static str>> = Lazy::new(|| {
    [
        "model",
        "input",
        "instructions",
        "tools",
        "tool_choice",
        "parallel_tool_calls",
        "reasoning",
        "text",
        "max_output_tokens",
        "temperature",
        "top_p",
        "truncation",
        "store",
        "previous_response_id",
        "conversation",
        "include",
        "stream",
        "stream_options",
        "background",
        "max_tool_calls",
        "metadata",
        "prompt",
        "prompt_cache_key",
        "prompt_cache_retention",
        "safety_identifier",
        "service_tier",
        "top_logprobs",
        "user",
    ]
    .into_iter()
    .collect()
});

pub fn filter_responses_create_body(body: &Value) -> Value {
    let Some(obj) = body.as_object() else {
        return Value::Object(Map::new());
    };

    let mut out = Map::new();
    for (k, v) in obj {
        if RESPONSES_CREATE_KEYS.contains(k.as_str()) {
            out.insert(k.clone(), v.clone());
        }
    }
    Value::Object(out)
}

/// proxy 模式：不加 MCP tools；仅做 request allowlist + input sanitize + web_search 限制 + store 强制
pub fn build_proxy_request(cfg: &Config, raw_body: &Value, stream: bool) -> Value {
    let mut req = filter_responses_create_body(raw_body);

    let Some(obj) = req.as_object_mut() else {
        return req;
    };

    if cfg.gateway_force_store {
        obj.insert("store".to_string(), Value::Bool(true));
    }

    // sanitize input
    let input_v = obj.get("input").cloned().unwrap_or(Value::String("".to_string()));
    obj.insert("input".to_string(), Value::Array(sanitize_responses_input(&input_v)));

    // stream flag
    obj.insert("stream".to_string(), Value::Bool(stream));

    // tools restrictions (web_search*)
    if let Some(tools) = obj.get("tools").and_then(|v| v.as_array()) {
        let mut t2 = Vec::new();
        for t in tools {
            if t.is_object() {
                t2.push(apply_web_search_restrictions(t, cfg));
            }
        }
        obj.insert("tools".to_string(), Value::Array(t2));
    }

    req
}
