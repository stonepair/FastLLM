//! `/api/sync`: how other sites read this site's upstreams.
//! A distribution key (`fl-sync-`) reads
//! the upstreams in the groups it is given, as they are: the vendor's
//! address, protocol, models, key and proxy. Nothing about this site's
//! pricing, customers or health goes out.

pub(crate) mod claims;
pub(crate) mod feed;
pub(crate) mod follow;

use std::sync::Arc;

use axum::Router;
use axum::routing::{get, post};

use crate::state::AppState;

pub(crate) fn router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/v1/groups", get(feed::groups))
        .route("/v1/groups/{uid}/changes", get(feed::changes))
        .route("/v1/groups/{uid}/browse", get(feed::browse))
        .route("/v1/upstreams/lookup", post(feed::lookup))
}
