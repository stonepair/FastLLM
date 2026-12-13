//! `GET /api/admin/info`: gateway version and status.

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use serde::Serialize;

use super::auth::Caller;
use crate::state::AppState;

/// Gateway version and status.
#[derive(Debug, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct Info {
    version: &'static str,
    /// Upstreams currently serving requests.
    upstreams: usize,
    /// Of those, the ones failing too often to be tried for now.
    tripped: usize,
    /// Of those, the ones whose key is cooling down after a failure.
    cooling: usize,
    /// Upstreams in the database, serving or not: 0 before any is added.
    configured: usize,
    /// Days of request logs kept (the `log_retention_days` setting); 0 keeps
    /// them forever.
    log_retention_days: u32,
    /// Days of audit entries kept (the `audit_retention_days` setting);
    /// 0 keeps them forever.
    audit_retention_days: u32,
}

/// Gateway version and status. Also lets the UI check a token.
pub(super) async fn info(_: Caller, State(st): State<Arc<AppState>>) -> Json<Info> {
    let h = st.health_summary().await;
    Json(Info {
        version: env!("CARGO_PKG_VERSION"),
        upstreams: h.serving,
        tripped: h.tripped,
        cooling: h.cooling,
        configured: h.configured,
        log_retention_days: st.log_retention_days(),
        audit_retention_days: st.audit_retention_days(),
    })
}
