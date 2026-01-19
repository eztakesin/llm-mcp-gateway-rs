use std::sync::Arc;

use axum::{extract::State, response::IntoResponse, Json};
use serde_json::json;

use crate::{state::AppState, util::json::now_ts};

pub async fn list_models(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let mut data = Vec::new();
    let mut seen = std::collections::HashSet::<String>::new();

    for m in &state.cfg.upstream_models {
        if m.trim().is_empty() || seen.contains(m) {
            continue;
        }
        seen.insert(m.clone());
        data.push(json!({
            "id": m,
            "object": "model",
            "created": now_ts(),
            "owned_by": "apex-gateway-rs",
        }));
    }

    Json(json!({"object": "list", "data": data}))
}
