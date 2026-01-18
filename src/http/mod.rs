use std::sync::Arc;

use axum::{
    routing::{get, post},
    Router,
};
use tower_http::cors::{AllowOrigin, Any, CorsLayer};

use crate::{http::middleware::private_network_access, state::AppState};

pub mod health;
pub mod middleware;
pub mod models;
pub mod responses;

pub fn router(state: Arc<AppState>) -> Router {
    // CORS
    let mut cors = if state.cfg.cors_allow_origins.is_empty() {
        CorsLayer::new()
            .allow_origin(Any)
            .allow_methods(Any)
            .allow_headers(Any)
    } else {
        let origins: Vec<_> = state
            .cfg
            .cors_allow_origins
            .iter()
            .filter_map(|s| s.parse().ok())
            .collect();

        CorsLayer::new()
            .allow_origin(AllowOrigin::list(origins))
            .allow_methods(Any)
            .allow_headers(Any)
    };

    if state.cfg.cors_allow_credentials {
        cors = cors.allow_credentials(true);
    }

    Router::new()
        .route("/v1/models", get(models::list_models))
        .route("/v1/responses", post(responses::responses_endpoint))
        .route("/health", get(health::health))
        .layer(cors)
        // axum 0.8 middleware::from_fn signature uses extract::Request + Next ([docs.rs](https://docs.rs/axum/latest/axum/middleware/fn.from_fn.html?utm_source=openai))
        .layer(axum::middleware::from_fn(private_network_access))
        .with_state(state)
}
