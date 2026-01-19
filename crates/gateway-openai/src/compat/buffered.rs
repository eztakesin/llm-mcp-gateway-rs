use std::{convert::Infallible, sync::Arc, time::Duration};

use axum::{
    http::{header, HeaderMap, HeaderName, HeaderValue},
    response::{
        sse::{Event, Sse},
        IntoResponse,
        Response,
    },
};
use futures::StreamExt;
use serde_json::json;
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;

use crate::{
    compat::emitter::emit_compat_sse_events,
    state::AppState,
    toolloop,
    util::json::{drop_nulls, set_sequence_number},
};

fn sse_headers() -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    headers.insert(header::CONNECTION, HeaderValue::from_static("keep-alive"));
    headers.insert(HeaderName::from_static("x-accel-buffering"), HeaderValue::from_static("no"));
    headers
}

pub fn stream_buffered(state: Arc<AppState>, body: serde_json::Value, enable_mcp_tools: bool) -> Response {
    let (tx, rx) = mpsc::channel::<Event>(512);
    let cfg = state.cfg.clone();

    tokio::spawn(async move {
        let mut seq: u64 = 0;

        // keepalive immediately
        let _ = tx
            .send(Event::default().data(drop_nulls(json!({ "type": "keepalive", "sequence_number": seq })).to_string()))
            .await;
        seq += 1;

        // run tool loop in background
        let mut task = tokio::spawn(toolloop::run_nonstream(state.clone(), body.clone(), enable_mcp_tools));

        loop {
            tokio::select! {
                res = &mut task => {
                    match res {
                        Ok(Ok(final_resp)) => {
                            let events = emit_compat_sse_events(&final_resp);

                            // IMPORTANT: re-number sequence_number to be strictly increasing across keepalives + final events
                            for mut ev in events {
                                set_sequence_number(&mut ev, seq);
                                seq += 1;
                                let _ = tx.send(Event::default().data(drop_nulls(ev).to_string())).await;
                            }

                            let _ = tx.send(Event::default().data("[DONE]")).await;
                        }

                        Ok(Err(e)) => {
                            // Upstream OpenAI error -> emit an error event, then [DONE]
                            let mut err_ev = json!({
                                "type": "error",
                                "sequence_number": seq,
                                "error": e.body.get("error").cloned().unwrap_or(json!({"message":"upstream_error"}))
                            });
                            set_sequence_number(&mut err_ev, seq);

                            let _ = tx.send(Event::default().data(drop_nulls(err_ev).to_string())).await;
                            let _ = tx.send(Event::default().data("[DONE]")).await;
                        }

                        Err(join_err) => {
                            // Tool loop task join error
                            let mut err_ev = json!({
                                "type": "error",
                                "sequence_number": seq,
                                "error": {
                                    "type": "api_error",
                                    "message": format!("tool loop task join error: {}", join_err)
                                }
                            });
                            set_sequence_number(&mut err_ev, seq);

                            let _ = tx.send(Event::default().data(drop_nulls(err_ev).to_string())).await;
                            let _ = tx.send(Event::default().data("[DONE]")).await;
                        }
                    }

                    break;
                }

                _ = tokio::time::sleep(Duration::from_secs_f64(cfg.sse_keepalive_sec)) => {
                    let _ = tx
                        .send(Event::default().data(drop_nulls(json!({ "type": "keepalive", "sequence_number": seq })).to_string()))
                        .await;
                    seq += 1;
                }
            }
        }
    });

    let stream = ReceiverStream::new(rx).map(|ev| Ok::<Event, Infallible>(ev));
    let sse = Sse::new(stream);

    let mut resp = sse.into_response();
    resp.headers_mut().extend(sse_headers());
    resp
}
