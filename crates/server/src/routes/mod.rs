mod health;

use std::sync::Arc;

use axum::Router;
use axum::extract::DefaultBodyLimit;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};

use crate::admin::{self, AdminError};
use crate::models;
use crate::relay;
use crate::state::AppState;
use crate::ui;

pub(crate) fn router(state: Arc<AppState>) -> Router {
    let limit = state.max_body_bytes();
    Router::new()
        .route("/health", get(health::health))
        .route("/readyz", get(health::ready))
        .route("/metrics", get(health::metrics))
        .route("/v1/models", get(models::list))
        .route("/v1beta/models", get(models::list_gemini))
        .route("/v1/chat/completions", post(relay::openai_chat))
        .route("/v1/responses", post(relay::openai_responses))
        .route("/v1/embeddings", post(relay::embeddings))
        .route("/v1/rerank", post(relay::rerank))
        .route("/v1/messages", post(relay::anthropic))
        .route("/v1beta/models/{*target}", post(relay::gemini))
        .nest("/api/admin", admin::router(state.clone()))
        .nest("/api/sync", crate::sync::router())
        .route(
            "/api/payments/stripe/webhook",
            post(crate::payments::webhook).layer(DefaultBodyLimit::max(256 * 1024)),
        )
        .route(
            "/api/payments/epay/notify",
            get(crate::payments::epay_webhook)
                .post(crate::payments::epay_webhook)
                .layer(DefaultBodyLimit::max(8192)),
        )
        .fallback(ui::serve)
        .layer(DefaultBodyLimit::max(limit))
        .with_state(state)
}

/// JSON 404 for paths under the gateway's own prefixes.
pub(crate) fn api_not_found(path: &str) -> Response {
    AdminError::NotFound(format!("no route for {path}")).into_response()
}
