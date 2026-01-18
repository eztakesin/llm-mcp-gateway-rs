use serde_json::{json, Value};
use uuid::Uuid;

use crate::util::json::{drop_nulls, now_ts};

fn iter_output_text_parts(item: &Value) -> Vec<Value> {
    let mut parts = Vec::new();
    let Some(content) = item.get("content").and_then(|v| v.as_array()) else {
        return parts;
    };
    for p in content {
        if p.get("type").and_then(|v| v.as_str()) == Some("output_text")
            || p.get("type").and_then(|v| v.as_str()) == Some("refusal")
        {
            parts.push(p.clone());
        }
    }
    parts
}

fn make_created_response_skeleton(final_resp: &Value) -> Value {
    let rid = final_resp
        .get("id")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .unwrap_or_else(|| format!("resp-{}", Uuid::new_v4().simple()));

    let created_at = final_resp.get("created_at").and_then(|v| v.as_i64()).unwrap_or_else(now_ts);

    let model = final_resp
        .get("model")
        .and_then(|v| v.as_str())
        .unwrap_or("unknown")
        .to_string();

    drop_nulls(json!({
        "id": rid,
        "object": "response",
        "created_at": created_at,
        "status": "in_progress",
        "model": model,
        "output": [],
        "store": true
    }))
}

fn make_output_item_added_stub(item: &Value) -> Value {
    let t = item.get("type").and_then(|v| v.as_str()).unwrap_or("message");
    let item_id = item
        .get("id")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .unwrap_or_else(|| format!("item-{}", Uuid::new_v4().simple()));

    match t {
        "message" => json!({
            "type": "message",
            "id": item_id,
            "status": "in_progress",
            "role": "assistant",
            "content": []
        }),
        "reasoning" => json!({
            "type": "reasoning",
            "id": item_id,
            "status": "in_progress",
            "summary": [],
            "encrypted_content": item.get("encrypted_content").cloned()
        }),
        "web_search_call" => json!({
            "type": "web_search_call",
            "id": item_id,
            "status": "in_progress"
        }),
        "image_generation_call" => json!({
            "type": "image_generation_call",
            "id": item_id,
            "status": "in_progress"
        }),
        "function_call" => {
            // 兼容 big-AGI 更严格的 schema：function_call 需要 name/call_id/arguments
            let name = item.get("name").cloned().unwrap_or(Value::String("".to_string()));
            let call_id = item.get("call_id").cloned().unwrap_or(Value::String("".to_string()));
            let args = item.get("arguments").cloned().unwrap_or(Value::String("{}".to_string()));
            json!({
                "type": "function_call",
                "id": item.get("id").cloned(),
                "status": "in_progress",
                "name": name,
                "call_id": call_id,
                "arguments": args
            })
        }
        _ => json!({
            "type": t,
            "id": item_id,
            "status": "in_progress"
        }),
    }
}

/// 返回的 events 中 `sequence_number` 从 0 开始（和 Python emitter 一致）
pub fn emit_compat_sse_events(final_resp: &Value) -> Vec<Value> {
    let final_resp = drop_nulls(final_resp.clone());

    let mut events: Vec<Value> = Vec::new();
    let mut seq: u64 = 0;

    // response.created
    events.push(json!({
        "type": "response.created",
        "sequence_number": seq,
        "response": make_created_response_skeleton(&final_resp)
    }));
    seq += 1;

    let output = final_resp.get("output").and_then(|v| v.as_array()).cloned().unwrap_or_default();

    for (out_i, item) in output.iter().enumerate() {
        let out_i = out_i as u64;
        if !item.is_object() {
            continue;
        }

        let item_id = item
            .get("id")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| format!("item-{}", Uuid::new_v4().simple()));

        // output_item.added
        events.push(drop_nulls(json!({
            "type": "response.output_item.added",
            "sequence_number": seq,
            "output_index": out_i,
            "item": make_output_item_added_stub(item)
        })));
        seq += 1;

        // message incremental parts
        if item.get("type").and_then(|v| v.as_str()) == Some("message") {
            let parts = iter_output_text_parts(item);

            for (content_i, part) in parts.iter().enumerate() {
                let content_i = content_i as u64;
                let ptype = part.get("type").and_then(|v| v.as_str()).unwrap_or("output_text");

                let part_stub = match ptype {
                    "output_text" => json!({"type":"output_text","text":"","annotations":[]}),
                    "refusal" => json!({"type":"refusal","refusal":""}),
                    _ => json!({"type":"output_text","text":"","annotations":[]}),
                };

                // content_part.added
                events.push(drop_nulls(json!({
                    "type": "response.content_part.added",
                    "sequence_number": seq,
                    "output_index": out_i,
                    "item_id": item_id,
                    "content_index": content_i,
                    "part": part_stub
                })));
                seq += 1;

                if ptype == "output_text" {
                    let text = part.get("text").and_then(|v| v.as_str()).unwrap_or("").to_string();

                    // output_text.delta (send whole text in one chunk)
                    events.push(drop_nulls(json!({
                        "type": "response.output_text.delta",
                        "sequence_number": seq,
                        "output_index": out_i,
                        "item_id": item_id,
                        "content_index": content_i,
                        "delta": text
                    })));
                    seq += 1;

                    // output_text.done
                    events.push(drop_nulls(json!({
                        "type": "response.output_text.done",
                        "sequence_number": seq,
                        "output_index": out_i,
                        "item_id": item_id,
                        "content_index": content_i,
                        "text": text
                    })));
                    seq += 1;

                    // annotations -> response.output_text.annotation.added
                    if let Some(anns) = part.get("annotations").and_then(|v| v.as_array()) {
                        for (ann_i, ann) in anns.iter().enumerate() {
                            let ann_i = ann_i as u64;
                            if !ann.is_object() {
                                continue;
                            }
                            events.push(drop_nulls(json!({
                                "type": "response.output_text.annotation.added",
                                "sequence_number": seq,
                                "output_index": out_i,
                                "item_id": item_id,
                                "content_index": content_i,
                                "annotation_index": ann_i,
                                "annotation": ann
                            })));
                            seq += 1;
                        }
                    }
                }

                // content_part.done (full part)
                events.push(drop_nulls(json!({
                    "type": "response.content_part.done",
                    "sequence_number": seq,
                    "output_index": out_i,
                    "item_id": item_id,
                    "content_index": content_i,
                    "part": part
                })));
                seq += 1;
            }
        }

        // output_item.done (full item)
        events.push(drop_nulls(json!({
            "type": "response.output_item.done",
            "sequence_number": seq,
            "output_index": out_i,
            "item": item
        })));
        seq += 1;
    }

    // response.completed
    events.push(drop_nulls(json!({
        "type": "response.completed",
        "sequence_number": seq,
        "response": final_resp
    })));

    events
}
