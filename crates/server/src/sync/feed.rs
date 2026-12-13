//! `/api/sync/v1/…`: what a distribution key reads, a group at a time and
//! a page at a time. A supplier's group may hold thousands of upstreams,
//! so a downstream site browses it in
//! pages, fetches the ones it picks, and follows it by revision.

use std::collections::HashMap;
use std::sync::Arc;

use axum::Json;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, RawQuery, State};
use axum::http::HeaderMap;
use fastllm_store::{SyncKeyRecord, UpstreamRecord};
use serde::{Deserialize, Serialize};

use crate::admin::AdminError;
use crate::admin::error::store_error;
use crate::state::AppState;

/// The `settings` an upstream takes with it: how it is routed, not this
/// site's bookkeeping about it.
pub(crate) use fastllm_store::SHARED_SETTINGS;

/// Most entries a page of changes or a lookup holds.
pub(crate) const MAX_PAGE: i64 = 500;
/// Most upstreams one lookup names.
pub(crate) const MAX_LOOKUP: usize = 200;

/// `GET /api/sync/v1/groups`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct FeedGroups {
    /// The groups it may read, by name.
    pub(crate) groups: Vec<FeedGroup>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct FeedGroup {
    pub(crate) uid: String,
    pub(crate) name: String,
    pub(crate) description: Option<String>,
    /// How many upstreams it gives out.
    pub(crate) upstreams: i64,
}

/// An upstream as it goes out: enough to serve from it directly.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct FeedUpstream {
    /// Global identity: the same on every site it reaches.
    pub(crate) uid: String,
    pub(crate) name: String,
    pub(crate) protocol: String,
    pub(crate) provider: String,
    pub(crate) base_url: String,
    /// The proxy it is reached through, when it has one.
    pub(crate) proxy: Option<String>,
    pub(crate) models: Vec<FeedModel>,
    /// Routing settings only.
    #[cfg_attr(feature = "ts", ts(type = "Record<string, unknown>"))]
    pub(crate) settings: serde_json::Map<String, serde_json::Value>,
    /// The vendor's key.
    pub(crate) key: String,
}

/// A model an upstream serves: the name clients ask for, and the vendor's
/// when it differs.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct FeedModel {
    pub(crate) model: String,
    pub(crate) upstream_model: Option<String>,
}

/// `GET /api/sync/v1/groups/{uid}/changes?since=&limit=`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct FeedChanges {
    /// Upstreams given out that changed (or joined), by revision.
    pub(crate) upstreams: Vec<FeedUpstream>,
    /// Uids no longer given out in the group.
    pub(crate) removed: Vec<String>,
    /// `since` for the next read.
    pub(crate) next: i64,
    /// More follow now.
    pub(crate) more: bool,
}

/// `GET /api/sync/v1/groups/{uid}/browse?q=&offset=&limit=`: a page of
/// the group's upstreams, without their keys.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct FeedBrowse {
    /// How many match in all.
    pub(crate) total: i64,
    pub(crate) upstreams: Vec<FeedListed>,
}

/// An upstream as browsed: what to pick it by.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct FeedListed {
    pub(crate) uid: String,
    pub(crate) name: String,
    pub(crate) protocol: String,
    pub(crate) provider: String,
    pub(crate) base_url: String,
    /// Reached through a proxy (which is not shown).
    pub(crate) proxied: bool,
    /// The model names clients ask for.
    pub(crate) models: Vec<String>,
}

/// Body of `POST /api/sync/v1/upstreams/lookup`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct LookupRequest {
    pub(crate) uids: Vec<String>,
}

/// What a lookup found: those of `uids` it may read; the rest are left out.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct LookupResult {
    pub(crate) upstreams: Vec<FeedUpstream>,
}

fn outgoing(u: UpstreamRecord) -> Option<FeedUpstream> {
    let key = u.key?.secret;
    Some(FeedUpstream {
        settings: u
            .settings
            .into_iter()
            .filter(|(k, _)| SHARED_SETTINGS.contains(&k.as_str()))
            .collect(),
        uid: u.uid,
        name: u.name,
        protocol: u.protocol.as_str().to_owned(),
        provider: u.provider.as_str().to_owned(),
        base_url: u.base_url,
        proxy: u.proxy.filter(|p| !p.trim().is_empty()),
        models: u
            .models
            .into_iter()
            .map(|m| FeedModel {
                model: m.model,
                upstream_model: m.upstream_model,
            })
            .collect(),
        key,
    })
}

/// The caller's distribution key.
async fn caller(st: &AppState, headers: &HeaderMap) -> Result<SyncKeyRecord, AdminError> {
    let key = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::trim)
        .unwrap_or_default();
    st.store()
        .sync_keys()
        .authenticate(key)
        .await
        .map_err(store_error)?
        .ok_or(AdminError::Unauthorized("unauthorized"))
}

/// The local id of group `uid`, when `k` may read it. One it may not is
/// as missing as one that does not exist.
async fn readable(st: &AppState, k: &SyncKeyRecord, uid: &str) -> Result<i64, AdminError> {
    let groups = st
        .store()
        .sync_feed()
        .groups(&k.groups)
        .await
        .map_err(store_error)?;
    groups
        .into_iter()
        .find(|g| g.uid == uid)
        .map(|g| g.id)
        .ok_or_else(|| AdminError::NotFound(format!("group {uid} not found")))
}

/// Upstreams `ids` as they go out, in that order.
async fn load(st: &AppState, ids: &[i64]) -> Result<Vec<FeedUpstream>, AdminError> {
    let mut by_id: HashMap<i64, UpstreamRecord> = st
        .upstreams()
        .load_ids(ids)
        .await
        .map_err(store_error)?
        .into_iter()
        .map(|u| (u.id, u))
        .collect();
    Ok(ids
        .iter()
        .filter_map(|id| by_id.remove(id))
        .filter_map(outgoing)
        .collect())
}

/// Records that `k` was handed keys: only then, so polling that finds
/// nothing new leaves no trace.
async fn audit_handed(
    st: &AppState,
    k: &SyncKeyRecord,
    headers: &HeaderMap,
    group: Option<&str>,
    ups: &[FeedUpstream],
) {
    if ups.is_empty() {
        return;
    }
    let entry = fastllm_store::AuditEntry {
        actor: fastllm_store::Actor::AccessToken(k.name.clone()),
        member: None,
        source: fastllm_store::Source::Api,
        client: headers
            .get(axum::http::header::USER_AGENT)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned),
        ip: None,
        action: "sync.fetch",
        object_type: "sync_key",
        object_id: Some(k.id),
        before: None,
        after: Some(serde_json::json!({
            "group": group,
            "upstreams": ups.iter().map(|u| &u.uid).collect::<Vec<_>>(),
        })),
    };
    if let Err(e) = st.audit_log().record(&entry).await {
        tracing::error!(error = %e, "writing the audit log failed");
    }
}

fn number(p: &HashMap<String, String>, key: &str, default: i64) -> Result<i64, AdminError> {
    match p.get(key).map(|v| v.trim()).filter(|v| !v.is_empty()) {
        None => Ok(default),
        Some(n) => n
            .parse::<i64>()
            .ok()
            .filter(|n| *n >= 0)
            .ok_or_else(|| AdminError::BadRequest(format!("`{key}` must be a whole number"))),
    }
}

pub(crate) async fn groups(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Json<FeedGroups>, AdminError> {
    let k = caller(&st, &headers).await?;
    let groups = st
        .store()
        .sync_feed()
        .groups(&k.groups)
        .await
        .map_err(store_error)?;
    Ok(Json(FeedGroups {
        groups: groups
            .into_iter()
            .map(|g| FeedGroup {
                uid: g.uid,
                name: g.name,
                description: g.description,
                upstreams: g.upstreams,
            })
            .collect(),
    }))
}

pub(crate) async fn changes(
    State(st): State<Arc<AppState>>,
    Path(uid): Path<String>,
    headers: HeaderMap,
    RawQuery(q): RawQuery,
) -> Result<Json<FeedChanges>, AdminError> {
    let k = caller(&st, &headers).await?;
    let group = readable(&st, &k, &uid).await?;
    let p = crate::admin::query_params(q.as_deref());
    let since = number(&p, "since", 0)?;
    let limit = number(&p, "limit", 200)?.clamp(1, MAX_PAGE);
    let page = st
        .store()
        .sync_feed()
        .changes(group, since, limit)
        .await
        .map_err(store_error)?;
    let upstreams = load(&st, &page.upstreams).await?;
    audit_handed(&st, &k, &headers, Some(&uid), &upstreams).await;
    Ok(Json(FeedChanges {
        upstreams,
        removed: page.removed.into_iter().map(|(uid, _)| uid).collect(),
        next: page.next,
        more: page.more,
    }))
}

pub(crate) async fn browse(
    State(st): State<Arc<AppState>>,
    Path(uid): Path<String>,
    headers: HeaderMap,
    RawQuery(q): RawQuery,
) -> Result<Json<FeedBrowse>, AdminError> {
    let k = caller(&st, &headers).await?;
    let group = readable(&st, &k, &uid).await?;
    let p = crate::admin::query_params(q.as_deref());
    let offset = number(&p, "offset", 0)?;
    let limit = number(&p, "limit", 50)?.clamp(1, 200);
    let found = st
        .store()
        .sync_feed()
        .browse(group, p.get("q").map(String::as_str), offset, limit)
        .await
        .map_err(store_error)?;
    let mut by_id: HashMap<i64, UpstreamRecord> = st
        .upstreams()
        .load_ids(&found.upstreams)
        .await
        .map_err(store_error)?
        .into_iter()
        .map(|u| (u.id, u))
        .collect();
    Ok(Json(FeedBrowse {
        total: found.total,
        upstreams: found
            .upstreams
            .iter()
            .filter_map(|id| by_id.remove(id))
            .map(|u| FeedListed {
                proxied: u.proxy.as_deref().is_some_and(|p| !p.trim().is_empty()),
                models: u.models.into_iter().map(|m| m.model).collect(),
                uid: u.uid,
                name: u.name,
                protocol: u.protocol.as_str().to_owned(),
                provider: u.provider.as_str().to_owned(),
                base_url: u.base_url,
            })
            .collect(),
    }))
}

pub(crate) async fn lookup(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Result<Json<LookupRequest>, JsonRejection>,
) -> Result<Json<LookupResult>, AdminError> {
    let k = caller(&st, &headers).await?;
    let Json(body) = body.map_err(|e| AdminError::BadRequest(e.body_text()))?;
    if body.uids.len() > MAX_LOOKUP {
        return Err(AdminError::BadRequest(format!(
            "look up at most {MAX_LOOKUP} upstreams at a time"
        )));
    }
    let ids = st
        .store()
        .sync_feed()
        .lookup(&k.groups, &body.uids)
        .await
        .map_err(store_error)?;
    let upstreams = load(&st, &ids).await?;
    audit_handed(&st, &k, &headers, None, &upstreams).await;
    Ok(Json(LookupResult { upstreams }))
}
