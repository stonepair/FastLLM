//! `/api/admin/suppliers`: other sites this one syncs upstreams from.
//! A supplier is the other site's address and the distribution key it gave.
//! Its groups can be browsed a page at a time (without the keys, which never
//! reach the browser) and the picked
//! upstreams synced into a local group.

use std::collections::HashMap;
use std::sync::Arc;

use axum::Json;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, RawQuery, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use fastllm_protocol::relay::Protocol;
use fastllm_providers::Provider;
use fastllm_store::{
    GroupRef, Imported, NewUpstream, SHARED_SETTINGS, SupplierRecord, SupplierUpdate, UpstreamRef,
};
use serde::{Deserialize, Serialize};

use super::error::store_error;
use super::{Admin, AdminError, audit, snapshot};
use crate::state::AppState;
use crate::sync::feed::{FeedBrowse, FeedGroups, FeedUpstream, LookupResult, MAX_LOOKUP};

/// A supplier, as listed. Its distribution key is never shown.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct Supplier {
    id: i64,
    /// Short public id (`sup_` and ten hex digits).
    sid: String,
    name: String,
    /// The other site's address.
    base_url: String,
    /// The distribution key's start and end.
    hint: String,
    enabled: bool,
    /// Unix seconds.
    created_at: i64,
    /// Unix seconds of the last successful read; `null`: never.
    last_synced_at: Option<i64>,
    /// Why the last read failed; `null` once one works.
    last_error: Option<String>,
    /// Local upstreams that came from it.
    upstreams: i64,
}

impl From<SupplierRecord> for Supplier {
    fn from(r: SupplierRecord) -> Self {
        Self {
            id: r.id,
            sid: r.sid,
            name: r.name,
            base_url: r.base_url,
            hint: r.hint,
            enabled: r.enabled,
            created_at: r.created_at,
            last_synced_at: r.last_synced_at,
            last_error: r.last_error,
            upstreams: r.upstreams,
        }
    }
}

/// Body of `POST /api/admin/suppliers`.
#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateSupplierRequest {
    name: String,
    /// The other site's address, e.g. `https://b.example.com`.
    base_url: String,
    /// The distribution key (`fl-sync-…`) it gave this site.
    key: String,
}

/// Body of `PATCH /api/admin/suppliers/{id}`. Omitted fields are unchanged.
#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateSupplierRequest {
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional))]
    name: Option<String>,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional))]
    base_url: Option<String>,
    /// A new distribution key.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional))]
    key: Option<String>,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional))]
    enabled: Option<bool>,
}

/// One of a supplier's groups, as `GET /api/admin/suppliers/{id}/groups`
/// lists them.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct SupplierGroup {
    uid: String,
    name: String,
    description: Option<String>,
    /// How many upstreams it gives out.
    upstreams: i64,
}

/// A page of a supplier group's upstreams, without keys:
/// `GET /api/admin/suppliers/{id}/groups/{uid}/upstreams?q=&offset=&limit=`.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct SupplierUpstreams {
    /// How many match in all.
    total: i64,
    upstreams: Vec<SupplierUpstream>,
}

/// One of a supplier's upstreams, without its key.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct SupplierUpstream {
    uid: String,
    name: String,
    protocol: String,
    provider: String,
    base_url: String,
    /// Whether it is reached through a proxy (the address is not shown).
    proxied: bool,
    /// The models clients ask for.
    models: Vec<String>,
    /// The local upstream it was synced into, if it was.
    local_id: Option<i64>,
    /// It is here already, made here or from another supplier: it cannot
    /// be synced from this one.
    elsewhere: bool,
}

/// Body of `POST /api/admin/suppliers/{id}/sync`.
#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub(crate) struct SyncRequest {
    /// Uids of the supplier's upstreams to sync.
    upstreams: Vec<String>,
    /// A local group to put the new ones in, at its last level; those
    /// already in it keep their place.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    group: Option<i64>,
}

/// What a sync did.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct SyncResult {
    /// Local ids of the upstreams made now.
    created: Vec<i64>,
    /// Local ids of those synced before, updated.
    updated: Vec<i64>,
    /// Uids it could not sync, each with why.
    failed: Vec<SyncFailure>,
}

#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct SyncFailure {
    uid: String,
    name: Option<String>,
    reason: String,
}

/// Reads `path` under supplier `s`'s `/api/sync/v1`, noting on it how
/// that went.
pub(crate) async fn call<T: serde::de::DeserializeOwned>(
    st: &AppState,
    s: &SupplierRecord,
    method: reqwest::Method,
    path: &str,
    body: Option<&serde_json::Value>,
) -> Result<T, Remote> {
    let suppliers = st.store().suppliers();
    let key = suppliers
        .key_of(s.id)
        .await
        .map_err(|e| Remote::Here(store_error(e)))?;
    let client = st
        .admin_client(None)
        .map_err(|e| Remote::Here(AdminError::internal(e)))?;
    let mut req = client
        .request(method, format!("{}/api/sync/v1{path}", s.base_url))
        .bearer_auth(&key)
        .timeout(std::time::Duration::from_secs(30));
    if let Some(b) = body {
        req = req
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body(b.to_string());
    }
    let outcome = match req.send().await {
        Err(e) => Err(Remote::Failed(format!(
            "could not reach {}: {e}",
            s.base_url
        ))),
        Ok(r) if r.status() == reqwest::StatusCode::UNAUTHORIZED => Err(Remote::Failed(
            "the supplier refused the distribution key".to_owned(),
        )),
        Ok(r) if r.status() == reqwest::StatusCode::NOT_FOUND => Err(Remote::Gone),
        Ok(r) if !r.status().is_success() => Err(Remote::Failed(format!(
            "the supplier answered {}",
            r.status()
        ))),
        Ok(r) => match r.bytes().await {
            Err(e) => Err(Remote::Failed(format!(
                "reading the supplier's answer failed: {e}"
            ))),
            Ok(body) if body.len() > MAX_ANSWER => Err(Remote::Failed(
                "the supplier's answer is too large".to_owned(),
            )),
            Ok(body) => serde_json::from_slice::<T>(&body).map_err(|e| {
                Remote::Failed(format!("the supplier's answer is not understood: {e}"))
            }),
        },
    };
    let note = match &outcome {
        Err(Remote::Failed(m)) => Some(m.as_str()),
        _ => None,
    };
    if !matches!(outcome, Err(Remote::Here(_) | Remote::Gone))
        && let Err(e) = suppliers.note_read(s.id, note).await
    {
        tracing::warn!(error = %e, supplier = s.id, "noting a supplier read failed");
    }
    outcome
}

/// Largest answer read from a supplier: a full page of changes is a few
/// hundred upstreams.
const MAX_ANSWER: usize = 16 * 1024 * 1024;

/// How a call to a supplier failed.
#[derive(Debug)]
pub(crate) enum Remote {
    /// It could not be reached, refused, or answered nonsense.
    Failed(String),
    /// What was asked for is not there for this key (a group taken off).
    Gone,
    /// Something here went wrong.
    Here(AdminError),
}

impl From<Remote> for AdminError {
    fn from(r: Remote) -> Self {
        match r {
            Remote::Failed(m) => AdminError::BadGateway(m),
            Remote::Gone => AdminError::NotFound(
                "the supplier no longer shares that group with this site".to_owned(),
            ),
            Remote::Here(e) => e,
        }
    }
}

/// Reads an upstream from a supplier as one to store, checking what it
/// claims: a supplier is another site, not this one.
pub(crate) fn incoming(u: &FeedUpstream) -> Result<NewUpstream, String> {
    let protocol = Protocol::from_name(&u.protocol)
        .ok_or_else(|| format!("unknown protocol `{}`", u.protocol))?;
    let provider = Provider::from_name(&u.provider)
        .ok_or_else(|| format!("unknown provider `{}`", u.provider))?;
    let settings = u
        .settings
        .iter()
        .filter(|(k, _)| SHARED_SETTINGS.contains(&k.as_str()))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    if let Some(p) = &u.proxy
        && reqwest::Proxy::all(p).is_err()
    {
        return Err("its proxy is not a valid address".to_owned());
    }
    Ok(NewUpstream {
        name: u.name.clone(),
        protocol,
        provider,
        base_url: u.base_url.clone(),
        proxy: u.proxy.clone().filter(|p| !p.trim().is_empty()),
        enabled: true,
        settings,
        remark: None,
        models: u
            .models
            .iter()
            .map(|m| (m.model.clone(), m.upstream_model.clone()))
            .collect(),
        key: Some(u.key.clone()),
    })
}

pub(super) async fn list(
    _: Admin,
    State(st): State<Arc<AppState>>,
) -> Result<Json<Vec<Supplier>>, AdminError> {
    let list = st.store().suppliers().list().await.map_err(store_error)?;
    Ok(Json(list.into_iter().map(Supplier::from).collect()))
}

pub(super) async fn create(
    who: Admin,
    State(st): State<Arc<AppState>>,
    body: Result<Json<CreateSupplierRequest>, JsonRejection>,
) -> Result<Response, AdminError> {
    let Json(body) = body.map_err(|e| AdminError::BadRequest(e.body_text()))?;
    let suppliers = st.store().suppliers();
    let made = suppliers
        .create(&body.name, &body.base_url, &body.key)
        .await
        .map_err(store_error)?;
    // It must work before it is kept.
    if let Err(e) = call::<FeedGroups>(&st, &made, reqwest::Method::GET, "/groups", None).await {
        let _ = suppliers.delete(made.id).await;
        return Err(e.into());
    }
    let view = Supplier::from(suppliers.get(made.id).await.map_err(store_error)?);
    audit(
        &st,
        &who,
        "supplier.create",
        "supplier",
        Some(view.id),
        None,
        snapshot(&view),
    )
    .await;
    Ok((StatusCode::CREATED, Json(view)).into_response())
}

pub(super) async fn update(
    who: Admin,
    State(st): State<Arc<AppState>>,
    Path(id): Path<i64>,
    body: Result<Json<UpdateSupplierRequest>, JsonRejection>,
) -> Result<Json<Supplier>, AdminError> {
    let Json(body) = body.map_err(|e| AdminError::BadRequest(e.body_text()))?;
    let suppliers = st.store().suppliers();
    let before = Supplier::from(suppliers.get(id).await.map_err(store_error)?);
    let after = suppliers
        .update(
            id,
            &SupplierUpdate {
                name: body.name,
                base_url: body.base_url,
                key: body.key,
                enabled: body.enabled,
            },
        )
        .await
        .map_err(store_error)?;
    let view = Supplier::from(after);
    audit(
        &st,
        &who,
        "supplier.update",
        "supplier",
        Some(id),
        snapshot(&before),
        snapshot(&view),
    )
    .await;
    Ok(Json(view))
}

pub(super) async fn delete(
    who: Admin,
    State(st): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> Result<StatusCode, AdminError> {
    let suppliers = st.store().suppliers();
    let before = Supplier::from(suppliers.get(id).await.map_err(store_error)?);
    suppliers.delete(id).await.map_err(store_error)?;
    audit(
        &st,
        &who,
        "supplier.delete",
        "supplier",
        Some(id),
        snapshot(&before),
        None,
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

/// `GET /api/admin/suppliers/{id}/groups`: the groups it shares with
/// this site.
pub(super) async fn groups(
    _: Admin,
    State(st): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> Result<Json<Vec<SupplierGroup>>, AdminError> {
    let s = st.store().suppliers().get(id).await.map_err(store_error)?;
    let g: FeedGroups = call(&st, &s, reqwest::Method::GET, "/groups", None).await?;
    Ok(Json(
        g.groups
            .into_iter()
            .map(|g| SupplierGroup {
                uid: g.uid,
                name: g.name,
                description: g.description,
                upstreams: g.upstreams,
            })
            .collect(),
    ))
}

/// `GET /api/admin/suppliers/{id}/groups/{uid}/upstreams?q=&offset=&limit=`:
/// a page of one of its groups, without keys.
pub(super) async fn browse(
    _: Admin,
    State(st): State<Arc<AppState>>,
    Path((id, group)): Path<(i64, String)>,
    RawQuery(q): RawQuery,
) -> Result<Json<SupplierUpstreams>, AdminError> {
    let suppliers = st.store().suppliers();
    let s = suppliers.get(id).await.map_err(store_error)?;
    let p = super::query_params(q.as_deref());
    let mut query: Vec<(&str, &str)> = Vec::new();
    for k in ["q", "offset", "limit"] {
        if let Some(v) = p.get(k) {
            query.push((k, v));
        }
    }
    let path = format!(
        "/groups/{}/browse?{}",
        encode(&group),
        query
            .iter()
            .map(|(k, v)| format!("{k}={}", encode(v)))
            .collect::<Vec<_>>()
            .join("&")
    );
    let page: FeedBrowse = call(&st, &s, reqwest::Method::GET, &path, None).await?;
    let here: HashMap<String, i64> = suppliers
        .synced(id)
        .await
        .map_err(store_error)?
        .into_iter()
        .map(|(id, uid)| (uid, id))
        .collect();
    let uids: Vec<String> = page.upstreams.iter().map(|u| u.uid.clone()).collect();
    let elsewhere: std::collections::HashSet<String> = suppliers
        .elsewhere(id, &uids)
        .await
        .map_err(store_error)?
        .into_iter()
        .collect();
    Ok(Json(SupplierUpstreams {
        total: page.total,
        upstreams: page
            .upstreams
            .into_iter()
            .map(|u| SupplierUpstream {
                local_id: here.get(&u.uid).copied(),
                elsewhere: elsewhere.contains(&u.uid),
                proxied: u.proxied,
                models: u.models,
                uid: u.uid,
                name: u.name,
                protocol: u.protocol,
                provider: u.provider,
                base_url: u.base_url,
            })
            .collect(),
    }))
}

/// Percent-encodes a query or path component.
pub(crate) fn encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Most upstreams one manual sync names.
const MAX_SYNC: usize = 5000;

/// `POST /api/admin/suppliers/{id}/sync`: brings the picked upstreams
/// here, new ones into `group` at its last level, those synced before
/// updated in place.
pub(super) async fn sync(
    who: Admin,
    State(st): State<Arc<AppState>>,
    Path(id): Path<i64>,
    body: Result<Json<SyncRequest>, JsonRejection>,
) -> Result<Json<SyncResult>, AdminError> {
    let Json(body) = body.map_err(|e| AdminError::BadRequest(e.body_text()))?;
    if body.upstreams.is_empty() {
        return Err(AdminError::BadRequest("pick at least one upstream".into()));
    }
    if body.upstreams.len() > MAX_SYNC {
        return Err(AdminError::BadRequest(format!(
            "sync at most {MAX_SYNC} upstreams at a time"
        )));
    }
    let suppliers = st.store().suppliers();
    let s = suppliers.get(id).await.map_err(store_error)?;
    if !s.enabled {
        return Err(AdminError::BadRequest(format!(
            "supplier `{}` is disabled",
            s.name
        )));
    }
    let groups = st.groups();
    // Where new upstreams go: after the group's last level.
    let place = match body.group {
        Some(g) => {
            let rec = groups
                .list()
                .await
                .map_err(store_error)?
                .into_iter()
                .find(|x| x.id == g)
                .ok_or_else(|| AdminError::NotFound(format!("group {g} not found")))?;
            let last = rec.upstreams.iter().map(|m| m.place.priority).min();
            Some((
                g,
                rec.upstreams.iter().map(|m| m.upstream).collect::<Vec<_>>(),
                fastllm_store::Place {
                    priority: last.map_or(0, |p| p - 1),
                    weight: fastllm_store::DEFAULT_PLACE.weight,
                },
            ))
        }
        None => None,
    };
    let mut offered: HashMap<String, FeedUpstream> = HashMap::new();
    for chunk in body.upstreams.chunks(MAX_LOOKUP) {
        let found: LookupResult = call(
            &st,
            &s,
            reqwest::Method::POST,
            "/upstreams/lookup",
            Some(&serde_json::json!({ "uids": chunk })),
        )
        .await?;
        offered.extend(found.upstreams.into_iter().map(|u| (u.uid.clone(), u)));
    }
    let mut out = SyncResult {
        created: Vec::new(),
        updated: Vec::new(),
        failed: Vec::new(),
    };
    // Those it no longer offers are named by their copies here.
    let missing: Vec<String> = body
        .upstreams
        .iter()
        .filter(|u| !offered.contains_key(*u))
        .cloned()
        .collect();
    let local: HashMap<String, String> = if missing.is_empty() {
        HashMap::new()
    } else {
        suppliers
            .local_names(&missing)
            .await
            .map_err(store_error)?
            .into_iter()
            .collect()
    };
    for uid in &body.upstreams {
        let Some(u) = offered.get(uid) else {
            out.failed.push(SyncFailure {
                uid: uid.clone(),
                name: local.get(&uid.to_ascii_lowercase()).cloned(),
                reason: "the supplier no longer offers it".into(),
            });
            continue;
        };
        let fail = |reason: String| SyncFailure {
            uid: uid.clone(),
            name: Some(u.name.clone()),
            reason,
        };
        let up = match incoming(u) {
            Ok(up) => up,
            Err(r) => {
                out.failed.push(fail(r));
                continue;
            }
        };
        match st.store().import_upstream(id, &s.name, uid, &up).await {
            Ok(done) => {
                if let Some((g, members, place)) = &place
                    && !members.contains(&done.id())
                    && let Err(e) = groups
                        .add_upstream(&GroupRef::Id(*g), &UpstreamRef::Id(done.id()), *place)
                        .await
                {
                    out.failed.push(fail(e.to_string()));
                }
                match done {
                    Imported::Created(i) => out.created.push(i),
                    // Checked against the supplier: up to date either way.
                    Imported::Updated(i) | Imported::Unchanged(i) => out.updated.push(i),
                }
            }
            Err(e) => out.failed.push(fail(e.to_string())),
        }
    }
    super::reload_routes(&st).await?;
    audit(
        &st,
        &who,
        "supplier.sync",
        "supplier",
        Some(id),
        None,
        Some(serde_json::json!({
            "group": body.group,
            "created": out.created,
            "updated": out.updated,
            "failed": out.failed.iter().map(|f| &f.uid).collect::<Vec<_>>(),
        })),
    )
    .await;
    Ok(Json(out))
}
