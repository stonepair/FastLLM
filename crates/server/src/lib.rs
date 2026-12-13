//! HTTP layer of the gateway: routing, middleware and the relay pipeline.

mod admin;
mod billing;
mod client_auth;
mod config;
mod error;
mod log_writer;
mod metrics;
mod models;
mod payments;
mod rate_limit;
mod redis_state;
mod relay;
mod routes;
mod shared_routing;
mod state;
mod sync;
mod ui;

use std::sync::Arc;

use axum::Router;

pub use config::{Settings, default_database};
pub use state::AppState;

/// Builds the application router with all routes and middleware attached.
pub fn app(state: Arc<AppState>) -> Router {
    state.watch_routes();
    routes::router(state)
}

/// TypeScript declarations of the admin API types, for
/// `cargo xtask gen-ts`.
#[cfg(feature = "ts")]
#[must_use]
pub fn typescript_bindings() -> Vec<String> {
    admin::typescript_decls()
}
