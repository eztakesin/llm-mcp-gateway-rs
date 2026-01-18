use serde_json::{json, Map, Value};

fn sanitize_content_part(role: &str, part: &Value) -> Option<Value> {
    let role = role.trim().to_ascii_lowercase();

    if let Some(s) = part.as_str() {
        if role == "assistant" {
            return Some(json!({"type":"output_text","text": s}));
        }
        return Some(json!({"type":"input_text","text": s}));
    }

    let Some(obj) = part.as_object() else {
        let s = part.to_string();
        if role == "assistant" {
            return Some(json!({"type":"output_text","text": s}));
        }
        return Some(json!({"type":"input_text","text": s}));
    };

    let mut pt = obj.get("type").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();

    // Normalize legacy chat style
    if pt == "text" {
        pt = if role == "assistant" { "output_text" } else { "input_text" }.to_string();
    }

    match pt.as_str() {
        "input_text" => {
            let text = obj.get("text").and_then(|v| v.as_str()).unwrap_or("").to_string();
            if role == "assistant" {
                Some(json!({"type":"output_text","text": text}))
            } else {
                Some(json!({"type":"input_text","text": text}))
            }
        }
        "output_text" => {
            let text = obj.get("text").and_then(|v| v.as_str()).unwrap_or("").to_string();
            if role == "assistant" {
                Some(json!({"type":"output_text","text": text}))
            } else {
                Some(json!({"type":"input_text","text": text}))
            }
        }
        "refusal" => {
            let r = obj
                .get("refusal")
                .or_else(|| obj.get("text"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            if role == "assistant" {
                Some(json!({"type":"refusal","refusal": r}))
            } else {
                Some(json!({"type":"input_text","text": r}))
            }
        }
        "input_image" => {
            if role == "assistant" {
                return Some(json!({"type":"output_text","text":"[image_omitted]"}));
            }
            let mut out = Map::new();
            out.insert("type".to_string(), Value::String("input_image".to_string()));

            if let Some(url) = obj.get("image_url").and_then(|v| v.as_str()) {
                out.insert("image_url".to_string(), Value::String(url.to_string()));
            }
            if let Some(fid) = obj.get("file_id").and_then(|v| v.as_str()) {
                out.insert("file_id".to_string(), Value::String(fid.to_string()));
            }
            if let Some(detail) = obj.get("detail").and_then(|v| v.as_str()) {
                if detail == "auto" || detail == "low" || detail == "high" {
                    out.insert("detail".to_string(), Value::String(detail.to_string()));
                }
            }

            if !out.contains_key("image_url") && !out.contains_key("file_id") {
                return None;
            }

            Some(Value::Object(out))
        }
        "image_url" => {
            // chat completions image part -> convert to responses input_image
            if role == "assistant" {
                return Some(json!({"type":"output_text","text":"[image_omitted]"}));
            }

            let mut url: Option<String> = None;
            let mut detail: Option<String> = None;

            if let Some(img) = obj.get("image_url") {
                if let Some(img_obj) = img.as_object() {
                    url = img_obj.get("url").and_then(|v| v.as_str()).map(|s| s.to_string());
                    detail = img_obj.get("detail").and_then(|v| v.as_str()).map(|s| s.to_string());
                } else if let Some(s) = img.as_str() {
                    url = Some(s.to_string());
                }
            }

            let Some(url) = url else {
                return None;
            };

            let mut out = Map::new();
            out.insert("type".to_string(), Value::String("input_image".to_string()));
            out.insert("image_url".to_string(), Value::String(url));

            if let Some(d) = detail {
                if d == "auto" || d == "low" || d == "high" {
                    out.insert("detail".to_string(), Value::String(d));
                }
            }

            Some(Value::Object(out))
        }
        "input_file" => {
            if role == "assistant" {
                return Some(json!({"type":"output_text","text":"[file_omitted]"}));
            }

            let mut out = Map::new();
            out.insert("type".to_string(), Value::String("input_file".to_string()));

            for k in ["file_id", "filename", "file_data"] {
                if let Some(v) = obj.get(k) {
                    out.insert(k.to_string(), v.clone());
                }
            }

            if !out.contains_key("file_id") && !out.contains_key("file_data") {
                return None;
            }

            Some(Value::Object(out))
        }
        _ => {
            let s = Value::Object(obj.clone()).to_string();
            if role == "assistant" {
                Some(json!({"type":"output_text","text": s}))
            } else {
                Some(json!({"type":"input_text","text": s}))
            }
        }
    }
}

fn sanitize_input_item(item: &Value) -> Option<Value> {
    let Some(obj) = item.as_object() else {
        return None;
    };

    let t = obj.get("type").and_then(|v| v.as_str()).unwrap_or("").trim();

    match t {
        "message" => {
            let mut role = obj.get("role").and_then(|v| v.as_str()).unwrap_or("user").to_string();
            if role == "tool" || role == "function" {
                role = "assistant".to_string();
            }

            let content = obj.get("content").cloned().unwrap_or(Value::Null);
            let parts: Vec<Value> = if let Some(arr) = content.as_array() {
                arr.clone()
            } else if content.is_object() && content.get("type").is_some() {
                vec![content]
            } else {
                vec![content]
            };

            let mut clean_parts = Vec::new();
            for p in parts {
                if let Some(cp) = sanitize_content_part(&role, &p) {
                    clean_parts.push(cp);
                }
            }

            if clean_parts.is_empty() {
                if role == "assistant" {
                    clean_parts.push(json!({"type":"output_text","text":""}));
                } else {
                    clean_parts.push(json!({"type":"input_text","text":""}));
                }
            }

            Some(json!({"type":"message","role":role,"content": clean_parts}))
        }
        "function_call_output" => {
            let call_id = obj.get("call_id").and_then(|v| v.as_str()).unwrap_or("").to_string();
            if call_id.is_empty() {
                return None;
            }
            let output = obj.get("output").cloned().unwrap_or(Value::String("{}".to_string()));
            let out_str = if let Some(s) = output.as_str() {
                s.to_string()
            } else {
                output.to_string()
            };
            Some(json!({"type":"function_call_output","call_id": call_id, "output": out_str}))
        }
        _ => None,
    }
}

pub fn sanitize_responses_input(inp: &Value) -> Vec<Value> {
    if let Some(s) = inp.as_str() {
        return vec![json!({"type":"message","role":"user","content":[{"type":"input_text","text": s}]} )];
    }

    let Some(arr) = inp.as_array() else {
        return vec![json!({"type":"message","role":"user","content":[{"type":"input_text","text": inp.to_string()}]} )];
    };

    let mut out = Vec::new();
    for item in arr {
        if let Some(si) = sanitize_input_item(item) {
            out.push(si);
        }
    }

    if out.is_empty() {
        out.push(json!({"type":"message","role":"user","content":[{"type":"input_text","text": ""}]}));
    }

    out
}

pub fn pick_last_user_message(items: &[Value]) -> Vec<Value> {
    for it in items.iter().rev() {
        if it.get("type").and_then(|v| v.as_str()) == Some("message")
            && it.get("role").and_then(|v| v.as_str()) == Some("user")
        {
            return vec![it.clone()];
        }
    }
    items.iter().rev().take(1).cloned().collect()
}
