use std::{convert::Infallible, sync::Arc};

use axum::{
    extract::State,
    response::{sse::Event, IntoResponse, Response},
    Json,
};
use futures::StreamExt;
use serde_json::{json, Value};
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;

use crate::{
    compat::buffered::stream_buffered,
    openai::{request::build_proxy_request, sse::pump_passthrough_to_event_sender},
    state::AppState,
    toolloop,
    util::detect::is_utility_title_request,
    util::json::drop_nulls,
};

fn json_response(status: axum::http::StatusCode, body: Value) -> Response {
    (status, Json(drop_nulls(body))).into_response()
}

pub async fn responses_endpoint(State(state): State<Arc<AppState>>, Json(body): Json<Value>) -> Response {
    let Some(body_obj) = body.as_object() else {
        return json_response(
            axum::http::StatusCode::BAD_REQUEST,
            json!({"error":{"message":"Request body must be a JSON object","type":"invalid_request_error"}}),
        );
    };

    let client_stream = body_obj.get("stream").and_then(|v| v.as_bool()).unwrap_or(false);

    // Decide stream mode: proxy / compat / auto
    let requested_mode = body_obj
        .get("gateway_stream_mode")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();

    let mut mode = if !requested_mode.is_empty() {
        requested_mode
    } else {
        state.cfg.gateway_stream_mode.trim().to_ascii_lowercase()
    };

    if mode == "auto" {
        mode = if is_utility_title_request(&body) {
            "proxy".to_string()
        } else {
            "compat".to_string()
        };
    }

    let enable_mcp_tools = mode == "compat";

    if !client_stream {
        // -------- Non-stream --------
        if mode == "proxy" {
            let req = build_proxy_request(&state.cfg, &body, false);
            match state.oai.responses_create_json(&req).await {
                Ok(resp) => return json_response(axum::http::StatusCode::OK, resp),
                Err(e) => return json_response(e.status, e.body),
            }
        }

        // compat non-stream: tool loop
        match toolloop::run_nonstream(state.clone(), body.clone(), enable_mcp_tools).await {
            Ok(resp) => json_response(axum::http::StatusCode::OK, resp),
            Err(e) => json_response(e.status, e.body),
        }
    } else {
        // -------- Streaming --------
        if mode == "proxy" {
            // 逐事件透传：不改 JSON、不插入 keepalive、不重编号
            let req = build_proxy_request(&state.cfg, &body, true);
            let upstream = match state.oai.responses_create_stream(&req).await {
                Ok(r) => r,
                Err(e) => return json_response(e.status, e.body),
            };

            let (tx, rx) = mpsc::channel::<Event>(512);

            tokio::spawn(async move {
                match pump_passthrough_to_event_sender(upstream, tx.clone()).await {
                    Ok(seen_done) => {
                        if !seen_done {
                            let _ = tx.send(Event::default().data("[DONE]")).await;
                        }
                    }
                    Err(_) => {
                        // best-effort terminate
                        let _ = tx.send(Event::default().data("[DONE]")).await;
                    }
                }
            });

            let stream = ReceiverStream::new(rx).map(|ev| Ok::<Event, Infallible>(ev));
            let sse = axum::response::sse::Sse::new(stream);

            let mut resp = sse.into_response();
            resp.headers_mut().insert(
                axum::http::header::CACHE_CONTROL,
                axum::http::HeaderValue::from_static("no-cache"),
            );
            resp.headers_mut().insert(
                axum::http::header::CONNECTION,
                axum::http::HeaderValue::from_static("keep-alive"),
            );
            resp.headers_mut().insert(
                axum::http::HeaderName::from_static("x-accel-buffering"),
                axum::http::HeaderValue::from_static("no"),
            );
            return resp;
        }

        // compat streaming: buffered（完整事件序列）
        return stream_buffered(state.clone(), body.clone(), enable_mcp_tools);
    }
}
