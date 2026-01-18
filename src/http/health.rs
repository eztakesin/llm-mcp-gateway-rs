use std::{path::Path, sync::Arc};

use axum::{extract::State, response::IntoResponse, Json};
use serde_json::json;

use crate::state::AppState;

pub async fn health(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let idx_ok = Path::new(&state.cfg.docs_index_dir).join("index.sqlite").exists();

    Json(json!({
        "ok": true,
        "docs_index_ok": idx_ok,
        "model": state.cfg.upstream_model,
        "mcp_tools_loaded": state.mcp_function_tools.len(),
        "force_store": state.cfg.gateway_force_store,
        "stream_mode": state.cfg.gateway_stream_mode,
        "compat_streaming": state.cfg.gateway_compat_streaming,
    }))
}
