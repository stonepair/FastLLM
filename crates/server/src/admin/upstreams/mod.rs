//! `/api/admin/upstreams`: upstreams, with what the relay knows
//! about each right now.
//!
//! An upstream is one upstream credential. Its key is write-only: a list
//! shows the key's hint, never its value, and an edit sends a key only to
//! replace it, so the UI never holds a secret it did not just type.
//! Several keys for one upstream are several upstreams, made in one go by
//! `POST /upstreams/batch`. Every change reloads routing before responding.
//!
//! Runtime state (cooldowns, requests in flight, the failure breaker) comes
//! from memory; usage over the last day from the request log. Neither is
//! stored on the upstream row.

use std::collections::HashMap;
use std::sync::Arc;

use axum::Json;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use fastllm_protocol::relay::Protocol;
use fastllm_providers::Provider;
use fastllm_store::{GroupRef, NewUpstream, UpstreamRecord, UpstreamRef};

mod probe;
mod types;

pub(super) use self::probe::{
    apply_listing, check_listing, delete_model, list_models, test, test_draft,
};
pub(crate) use self::types::*;

use crate::admin::error::store_error;
use crate::admin::{Admin, AdminError, audit};
use crate::state::AppState;

/// `settings` keys the API reads and writes as fields; any others are
/// kept as they are.
const KNOWN_SETTINGS: [&str; 6] = [
    "max_concurrency",
    "max_sessions",
    "first_byte_timeout_secs",
    "allow_conversion",
    "test_model",
    // Written by the upstream listing check only; an edit keeps it.
    fastllm_core::listing::SETTING,
];

fn blank_to_none(s: Option<String>) -> Option<String> {
    s.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty())
}

fn setting_u32(rec: &UpstreamRecord, name: &str) -> Option<u32> {
    rec.settings
        .get(name)
        .and_then(serde_json::Value::as_u64)
        .filter(|n| *n > 0)
        .map(|n| u32::try_from(n).unwrap_or(u32::MAX))
}

/// `(client, upstream)` names of an upstream's models.
fn model_pairs(rec: &UpstreamRecord) -> impl Iterator<Item = (&str, &str)> {
    rec.models.iter().map(|m| {
        (
            m.model.as_str(),
            m.upstream_model.as_deref().unwrap_or(&m.model),
        )
    })
}

/// The upstream's models against its last upstream listing.
fn listing_view(st: &AppState, rec: &UpstreamRecord) -> ModelListing {
    let l = fastllm_core::listing::Listing::of(&rec.settings);
    let mut new_models = l.new_models(model_pairs(rec));
    // The newest releases first, as the model lists show them.
    new_models.sort_by(|a, b| {
        let date = |m: &str| st.model_release_date(m);
        date(b).cmp(&date(a)).then_with(|| a.cmp(b))
    });
    ModelListing {
        checked_at: l.checked_at,
        listed: u32::try_from(l.listed.len()).unwrap_or(u32::MAX),
        delisted: l.delisted(model_pairs(rec)),
        new_models,
        ignored: l.ignored.iter().cloned().collect(),
        kept: l.kept.iter().cloned().collect(),
    }
}

/// What [`view`] adds from the request log, by upstream id.
#[derive(Default)]
struct Recent {
    hourly: HashMap<i64, Vec<(i64, u64)>>,
    usage: HashMap<i64, fastllm_store::UpstreamUsage>,
    models: HashMap<i64, Vec<ModelHealth>>,
}

fn view(
    st: &AppState,
    rec: UpstreamRecord,
    groups: &HashMap<i64, Vec<(i64, fastllm_store::Place)>>,
    tags: &HashMap<i64, Vec<fastllm_store::Tag>>,
    recent: &Recent,
    include_cost_ratio: bool,
    shared: Option<&crate::shared_routing::RoutingView>,
) -> Upstream {
    let usage = &recent.usage;
    let rt = st.upstream_runtime(rec.id, shared);
    let key_id = rec.key.as_ref().map(|k| k.id);
    let served: std::collections::HashSet<String> =
        rec.models.iter().map(|m| m.model.clone()).collect();
    let listing = listing_view(st, &rec);
    let released = model_pairs(&rec)
        .filter_map(|(m, u)| {
            let d = st
                .model_release_date(u)
                .or_else(|| st.model_release_date(m))?;
            Some((m.to_owned(), d))
        })
        .collect();
    let usage = usage
        .get(&rec.id)
        .map_or_else(UpstreamUsage::default, |u| UpstreamUsage {
            requests: u.requests,
            hourly: recent.hourly.get(&rec.id).cloned().unwrap_or_default(),
            failed: u.failed,
            avg_first_byte_ms: u.avg_first_byte_ms,
            last_used_at: Some(u.last_used_at),
        });
    Upstream {
        id: rec.id,
        cost_ratio_ppm: include_cost_ratio.then_some(rec.cost_ratio_ppm),
        groups: groups
            .get(&rec.id)
            .into_iter()
            .flatten()
            .map(|(g, p)| Membership::of(*g, *p))
            .collect(),
        tags: crate::admin::reports::views(tags.get(&rec.id).cloned().unwrap_or_default()),
        max_concurrency: setting_u32(&rec, "max_concurrency"),
        max_sessions: setting_u32(&rec, "max_sessions"),
        first_byte_timeout_secs: rec
            .settings
            .get("first_byte_timeout_secs")
            .and_then(serde_json::Value::as_u64)
            .map(|n| u32::try_from(n).unwrap_or(u32::MAX)),
        allow_conversion: rec
            .settings
            .get("allow_conversion")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(true),
        test_model: rec
            .settings
            .get("test_model")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned),
        uid: rec.uid,
        sid: rec.sid,
        name: rec.name,
        protocol: rec.protocol.into(),
        provider: rec.provider.into(),
        base_url: rec.base_url,
        proxy: rec.proxy,
        enabled: rec.enabled,
        remark: rec.remark,
        models: rec
            .models
            .into_iter()
            .map(|m| UpstreamModel {
                model: m.model,
                upstream_model: m.upstream_model,
            })
            .collect(),
        key: rec.key.map(|k| UpstreamKey {
            id: k.id,
            hint: k.hint,
        }),
        model_health: recent.models.get(&rec.id).cloned().unwrap_or_default(),
        listing,
        released,
        created_at: rec.created_at,
        updated_at: rec.updated_at,
        origin_supplier_id: rec.origin_supplier_id,
        origin_gone_at: rec.origin_gone_at,
        runtime: UpstreamRuntime {
            serving: rt.serving,
            cooling_until: key_id.and_then(|k| st.key_cooling_until(k, shared)),
            missing_models: key_id
                .map(|k| st.key_lacked_models(k, shared))
                .unwrap_or_default()
                .into_iter()
                .filter(|(m, _)| served.contains(m))
                .map(|(model, until)| MissingModel { model, until })
                .collect(),
            in_flight: rt.in_flight,
            sessions: u32::try_from(rt.sessions).unwrap_or(u32::MAX),
            tripped: rt.tripped,
        },
        usage,
    }
}

/// The upstream as recorded in the audit log: its configuration, its key
/// as a hint, no runtime state.
fn audit_snapshot(c: &Upstream) -> Option<serde_json::Value> {
    let mut v = serde_json::to_value(c).ok()?;
    if let Some(o) = v.as_object_mut() {
        o.remove("runtime");
        o.remove("usage");
        o.remove("model_health");
        // Not edits: they change because of one, and the entry already
        // says when.
        o.remove("created_at");
        o.remove("updated_at");
    }
    Some(v)
}

async fn all(st: &AppState, include_cost_ratio: bool) -> Result<Vec<Upstream>, AdminError> {
    let records = st.upstreams().load().await.map_err(store_error)?;
    let groups = st.groups().memberships().await.map_err(store_error)?;
    let tags = st
        .tags()
        .all(fastllm_store::Tagged::Upstream)
        .await
        .map_err(store_error)?;
    const HOUR_MS: i64 = 3_600_000;
    let now = fastllm_core::clock::unix_millis();
    let since = now - crate::admin::USAGE_WINDOW_MS;
    let logs = st.request_logs();
    let (report, activity) = tokio::try_join!(
        logs.upstream_usage_report(since),
        logs.upstream_hourly_requests(since),
    )
    .map_err(store_error)?;
    let first_hour = since - since.rem_euclid(HOUR_MS);
    let mut hourly = HashMap::new();
    for (id, bucket, requests) in activity {
        let points = hourly.entry(id).or_insert_with(|| {
            (first_hour..=now)
                .step_by(HOUR_MS as usize)
                .map(|hour| (hour, 0))
                .collect::<Vec<_>>()
        });
        if let Some(point) = usize::try_from((bucket - first_hour) / HOUR_MS)
            .ok()
            .and_then(|index| points.get_mut(index))
        {
            point.1 = requests;
        }
    }
    let mut recent = Recent {
        hourly,
        usage: report
            .upstreams
            .into_iter()
            .map(|u| (u.upstream_id, u))
            .collect(),
        models: HashMap::new(),
    };
    for m in report.models {
        recent
            .models
            .entry(m.upstream_id)
            .or_default()
            .push(ModelHealth {
                model: m.model,
                requests: m.requests,
                failed: m.failed,
                last_at: m.last_at,
                last_status: m.last_status,
                last_ok: m.last_ok,
            });
    }
    let shared = st.shared_routing_view().await;
    Ok(records
        .into_iter()
        .map(|r| {
            view(
                st,
                r,
                &groups,
                &tags,
                &recent,
                include_cost_ratio,
                shared.as_ref(),
            )
        })
        .collect())
}

async fn get(st: &AppState, id: i64) -> Result<Upstream, AdminError> {
    all(st, false)
        .await?
        .into_iter()
        .find(|c| c.id == id)
        .ok_or_else(|| AdminError::NotFound(format!("upstream {id} not found")))
}

async fn record(st: &AppState, id: i64) -> Result<UpstreamRecord, AdminError> {
    st.upstreams()
        .load()
        .await
        .map_err(store_error)?
        .into_iter()
        .find(|c| c.id == id)
        .ok_or_else(|| AdminError::NotFound(format!("upstream {id} not found")))
}

/// An upstream input split into what each part of the store takes: the
/// upstream, group ids and tags.
type Parsed = (NewUpstream, Vec<MembershipInput>, Vec<(String, String)>);

/// The store's form of `input`; `settings` are the upstream's current ones,
/// so keys the API does not manage survive an edit.
fn to_new(
    input: UpstreamInput,
    mut settings: serde_json::Map<String, serde_json::Value>,
) -> Result<Parsed, AdminError> {
    // Checked before anything is written.
    let tags: Vec<(String, String)> = input
        .tags
        .into_iter()
        .map(crate::admin::reports::TagView::pair)
        .collect();
    fastllm_core::tags::normalize(tags.clone())
        .map_err(|e| AdminError::BadRequest(e.to_string()))?;
    for name in KNOWN_SETTINGS {
        if name != fastllm_core::listing::SETTING {
            settings.remove(name);
        }
    }
    for (name, v) in [
        ("max_concurrency", input.max_concurrency),
        ("max_sessions", input.max_sessions),
        ("first_byte_timeout_secs", input.first_byte_timeout_secs),
    ] {
        if let Some(n @ 1..) = v {
            settings.insert(name.into(), n.into());
        }
    }
    if !input.allow_conversion {
        settings.insert("allow_conversion".into(), false.into());
    }
    let proxy = blank_to_none(input.proxy);
    if let Some(p) = &proxy {
        reqwest::Proxy::all(p.as_str())
            .map_err(|e| AdminError::BadRequest(format!("invalid proxy: {e}")))?;
    }
    let models: Vec<(String, Option<String>)> = input
        .models
        .into_iter()
        .map(|m| (m.model.trim().to_owned(), blank_to_none(m.upstream_model)))
        .filter(|(m, _)| !m.is_empty())
        .collect();
    if let Some(m) = blank_to_none(input.test_model) {
        if !models.iter().any(|(x, _)| *x == m) {
            return Err(AdminError::BadRequest(format!(
                "test_model `{m}` is not one of the upstream's models"
            )));
        }
        settings.insert("test_model".into(), m.into());
    }
    let key = blank_to_none(input.key);
    let provider: Provider = input.provider.into();
    let base_url = input.base_url.trim().trim_end_matches('/').to_owned();
    let ch = NewUpstream {
        name: input.name.trim().to_owned(),
        protocol: input.protocol.into(),
        provider,
        base_url,
        proxy,
        enabled: input.enabled,
        settings,
        remark: blank_to_none(input.remark),
        models,
        key,
    };
    let mut groups = input.groups;
    groups.sort_by_key(|g| g.id);
    groups.dedup_by_key(|g| g.id);
    Ok((ch, groups, tags))
}

/// Checks that the key an upstream keeps still suits it (the store checks a
/// new one): a malformed AWS key or service account file, or a base URL
/// that lacks what the provider needs, is reported now rather than on the
/// first request.
fn check_kept_key(
    provider: Provider,
    base_url: &str,
    protocol: Protocol,
    key: &str,
) -> Result<(), AdminError> {
    if !provider.protocols().contains(&protocol) {
        // The store reports this one, in its own words.
        return Ok(());
    }
    provider
        .check(base_url, protocol, key)
        .map_err(|e| AdminError::BadRequest(format!("the current key: {e}")))
}

async fn set_tags(st: &AppState, id: i64, tags: Vec<(String, String)>) -> Result<(), AdminError> {
    st.tags()
        .set(fastllm_store::Tagged::Upstream, id, tags)
        .await
        .map(drop)
        .map_err(store_error)
}

/// Makes upstream `id` a member of exactly `groups`, each at its place
/// (a place left out keeps the current one).
async fn set_groups(st: &AppState, id: i64, groups: &[MembershipInput]) -> Result<(), AdminError> {
    let store = st.groups();
    let current = store
        .memberships()
        .await
        .map_err(store_error)?
        .remove(&id)
        .unwrap_or_default();
    let ch = UpstreamRef::Id(id);
    for g in groups {
        let now = current.iter().find(|(c, _)| *c == g.id).map(|(_, p)| *p);
        let want = g.place(now);
        if now != Some(want) {
            store
                .add_upstream(&GroupRef::Id(g.id), &ch, want)
                .await
                .map_err(store_error)?;
        }
    }
    for (g, _) in current
        .iter()
        .filter(|(g, _)| !groups.iter().any(|x| x.id == *g))
    {
        store
            .remove_upstream(&GroupRef::Id(*g), &ch)
            .await
            .map_err(store_error)?;
    }
    Ok(())
}

/// Fails unless every membership names a group.
async fn check_groups(st: &AppState, groups: &[MembershipInput]) -> Result<(), AdminError> {
    if groups.is_empty() {
        return Ok(());
    }
    let known: Vec<i64> = st
        .groups()
        .list()
        .await
        .map_err(store_error)?
        .into_iter()
        .map(|g| g.id)
        .collect();
    match groups.iter().find(|g| !known.contains(&g.id)) {
        Some(g) => Err(AdminError::BadRequest(format!("group {} not found", g.id))),
        None => Ok(()),
    }
}

pub(super) async fn list(
    who: Admin,
    State(st): State<Arc<AppState>>,
) -> Result<impl IntoResponse, AdminError> {
    let upstreams = all(&st, who.require_owner().is_ok()).await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(upstreams)))
}

pub(super) async fn create(
    who: Admin,
    State(st): State<Arc<AppState>>,
    body: Result<Json<UpstreamInput>, JsonRejection>,
) -> Result<Response, AdminError> {
    let Json(body) = body.map_err(|e| AdminError::BadRequest(e.body_text()))?;
    let (ch, groups, tags) = to_new(body, serde_json::Map::new())?;
    let mut made = create_upstreams(
        &st,
        &who,
        &ch,
        &[ch.key.clone().unwrap_or_default()],
        &groups,
        tags,
    )
    .await?;
    Ok((StatusCode::CREATED, Json(made.remove(0))).into_response())
}

/// `POST /api/admin/upstreams/batch`: one upstream per key, alike but for
/// the key, named `<name>`, `<name>-2`, ... All or none. Answers with the
/// upstreams made, in the order of the keys.
pub(super) async fn create_batch(
    who: Admin,
    State(st): State<Arc<AppState>>,
    body: Result<Json<BatchUpstreamInput>, JsonRejection>,
) -> Result<Response, AdminError> {
    let Json(body) = body.map_err(|e| AdminError::BadRequest(e.body_text()))?;
    let keys: Vec<String> = body
        .keys
        .into_iter()
        .map(|k| k.trim().to_owned())
        .filter(|k| !k.is_empty())
        .collect();
    if keys.len() > MAX_BATCH {
        return Err(AdminError::BadRequest(format!(
            "at most {MAX_BATCH} keys at once"
        )));
    }
    let (ch, groups, tags) = to_new(body.upstream, serde_json::Map::new())?;
    let made = create_upstreams(&st, &who, &ch, &keys, &groups, tags).await?;
    Ok((StatusCode::CREATED, Json(made)).into_response())
}

/// Most upstreams one batch makes.
const MAX_BATCH: usize = 200;

/// Creates an upstream per key in `keys`, puts each in `groups` with `tags`,
/// reloads routing and audits each; their views.
async fn create_upstreams(
    st: &AppState,
    who: &Admin,
    ch: &NewUpstream,
    keys: &[String],
    groups: &[MembershipInput],
    tags: Vec<(String, String)>,
) -> Result<Vec<Upstream>, AdminError> {
    check_groups(st, groups).await?;
    let ids = st
        .upstreams()
        .create_many(ch, keys)
        .await
        .map_err(store_error)?;
    for &id in &ids {
        set_groups(st, id, groups).await?;
        set_tags(st, id, tags.clone()).await?;
    }
    crate::admin::reload_routes(st).await?;
    let all = all(st, false).await?;
    let mut made = Vec::with_capacity(ids.len());
    for id in ids {
        let view = all
            .iter()
            .find(|c| c.id == id)
            .cloned()
            .ok_or_else(|| AdminError::NotFound(format!("upstream {id} not found")))?;
        tracing::info!(upstream = id, name = %view.name, "upstream created");
        audit(
            st,
            who,
            "upstream.create",
            "upstream",
            Some(id),
            None,
            audit_snapshot(&view),
        )
        .await;
        made.push(view);
    }
    Ok(made)
}

pub(super) async fn update(
    who: Admin,
    State(st): State<Arc<AppState>>,
    Path(id): Path<i64>,
    body: Result<Json<UpstreamInput>, JsonRejection>,
) -> Result<Json<Upstream>, AdminError> {
    let Json(body) = body.map_err(|e| AdminError::BadRequest(e.body_text()))?;
    let before = get(&st, id).await?;
    let current = record(&st, id).await?;
    let (ch, groups, tags) = to_new(body, current.settings)?;
    // A kept key must suit the upstream as it is now (its base URL or
    // provider may have changed).
    if ch.key.is_none()
        && let Some(k) = &current.key
    {
        check_kept_key(ch.provider, &ch.base_url, ch.protocol, &k.secret)?;
    }
    check_groups(&st, &groups).await?;
    st.upstreams().update(id, &ch).await.map_err(store_error)?;
    set_groups(&st, id, &groups).await?;
    set_tags(&st, id, tags).await?;
    crate::admin::reload_routes(&st).await?;
    tracing::info!(upstream = id, "upstream updated");
    let view = get(&st, id).await?;
    audit(
        &st,
        &who,
        "upstream.update",
        "upstream",
        Some(id),
        audit_snapshot(&before),
        audit_snapshot(&view),
    )
    .await;
    Ok(Json(view))
}

#[derive(serde::Deserialize, serde::Serialize)]
pub(super) struct CostRatio {
    cost_ratio_ppm: i64,
}

pub(super) async fn cost_ratio(
    who: Admin,
    State(st): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> Result<impl IntoResponse, AdminError> {
    who.require_owner()?;
    let cost_ratio_ppm = st
        .upstreams()
        .upstream_cost_ratio(id)
        .await
        .map_err(store_error)?;
    Ok((
        [(header::CACHE_CONTROL, "no-store")],
        Json(CostRatio { cost_ratio_ppm }),
    ))
}

pub(super) async fn set_cost_ratio(
    who: Admin,
    State(st): State<Arc<AppState>>,
    Path(id): Path<i64>,
    body: Result<Json<CostRatio>, JsonRejection>,
) -> Result<impl IntoResponse, AdminError> {
    who.require_owner()?;
    let Json(body) = body.map_err(|e| AdminError::BadRequest(e.body_text()))?;
    st.upstreams()
        .set_upstream_cost_ratio(id, body.cost_ratio_ppm)
        .await
        .map_err(store_error)?;
    crate::admin::reload_routes(&st).await?;
    audit(
        &st,
        &who,
        "upstream.update_cost_ratio",
        "upstream",
        Some(id),
        None,
        None,
    )
    .await;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(body)))
}

pub(super) async fn toggle(
    who: Admin,
    State(st): State<Arc<AppState>>,
    Path(id): Path<i64>,
    body: Result<Json<ToggleUpstreamRequest>, JsonRejection>,
) -> Result<Json<Upstream>, AdminError> {
    let Json(body) = body.map_err(|e| AdminError::BadRequest(e.body_text()))?;
    let before = get(&st, id).await?;
    st.upstreams()
        .set_enabled(&UpstreamRef::Id(id), body.enabled)
        .await
        .map_err(store_error)?;
    crate::admin::reload_routes(&st).await?;
    tracing::info!(upstream = id, enabled = body.enabled, "upstream toggled");
    let view = get(&st, id).await?;
    let action = if body.enabled {
        "upstream.enable"
    } else {
        "upstream.disable"
    };
    audit(
        &st,
        &who,
        action,
        "upstream",
        Some(id),
        audit_snapshot(&before),
        audit_snapshot(&view),
    )
    .await;
    Ok(Json(view))
}

pub(super) async fn delete(
    who: Admin,
    State(st): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> Result<StatusCode, AdminError> {
    let before = get(&st, id).await?;
    st.upstreams()
        .delete(&UpstreamRef::Id(id))
        .await
        .map_err(store_error)?;
    crate::admin::reload_routes(&st).await?;
    tracing::info!(upstream = id, "upstream deleted");
    audit(
        &st,
        &who,
        "upstream.delete",
        "upstream",
        Some(id),
        audit_snapshot(&before),
        None,
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

/// `GET /api/admin/upstreams/{id}/history`: the upstream's audit entries,
/// newest first, created and deleted included. Still answers after the
/// upstream is deleted, since the record must outlive it.
pub(super) async fn history(
    _: Admin,
    State(st): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> Result<Json<Vec<crate::admin::logs::AuditEntryView>>, AdminError> {
    let rows = st
        .audit_log()
        .list(&fastllm_store::AuditQuery {
            object_type: vec!["upstream".into()],
            object_id: Some(id),
            limit: 500,
            ..Default::default()
        })
        .await
        .map_err(store_error)?;
    Ok(Json(
        rows.into_iter()
            .map(crate::admin::logs::AuditEntryView::from)
            .collect(),
    ))
}
