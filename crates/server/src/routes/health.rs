use std::{sync::Arc, time::Duration};

use axum::{Json, extract::State, http::StatusCode};
use serde_json::{Value, json};

use crate::state::AppState;

/// Liveness probe.
pub(crate) async fn health() -> Json<Value> {
    Json(json!({ "status": "ok" }))
}

/// Readiness probe for load balancers.
pub(crate) async fn ready(State(state): State<Arc<AppState>>) -> (StatusCode, Json<Value>) {
    if !state.is_draining()
        && matches!(
            tokio::time::timeout(Duration::from_secs(1), state.check_readiness()).await,
            Ok(Ok(()))
        )
        && !state.is_draining()
    {
        (StatusCode::OK, Json(json!({ "status": "ready" })))
    } else {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "status": "unavailable" })),
        )
    }
}

/// `GET /metrics`: Prometheus text exposition.
///
/// Allowed with `FASTLLM_METRICS_TOKEN` as a bearer token; without one,
/// only from a loopback client (a
/// Prometheus on the same host, or a port forward) that did not come
/// through a proxy.
pub(crate) async fn metrics(
    State(st): State<Arc<AppState>>,
    req: axum::extract::Request,
) -> axum::response::Response {
    use axum::http::header;
    use axum::response::IntoResponse;
    use subtle::ConstantTimeEq;
    let headers = req.headers();
    let connect = req
        .extensions()
        .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>();
    let bearer = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::trim);
    let allowed = match bearer {
        Some(t) => st
            .metrics_token()
            .is_some_and(|m| bool::from(m.as_bytes().ct_eq(t.as_bytes()))),
        None => {
            connect.is_some_and(|c| c.0.ip().is_loopback())
                && !headers.contains_key("x-forwarded-for")
                && !headers.contains_key("forwarded")
        }
    };
    if !allowed {
        return (
            StatusCode::UNAUTHORIZED,
            "metrics need a bearer token: FASTLLM_METRICS_TOKEN\n",
        )
            .into_response();
    }
    (
        [(
            header::CONTENT_TYPE,
            "text/plain; version=0.0.4; charset=utf-8",
        )],
        st.render_metrics().await,
    )
        .into_response()
}
