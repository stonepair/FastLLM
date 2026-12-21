//! `/api/admin/api-keys`: client API keys for the relay endpoints.
//!
//! The secret is returned once, by `POST`; lists show only a hint. Every
//! change reloads the relay's API key snapshot before responding, so a
//! disabled or deleted API key is refused from the next request on.

use std::sync::Arc;

use axum::Json;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, RawQuery, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use fastllm_store::{ApiKeyRecord, ApiKeyScope};
use serde::{Deserialize, Serialize};

use super::error::store_error;
use super::{Admin, AdminError, audit, snapshot};
use crate::state::AppState;

/// An API key as listed. Never includes the secret.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct ApiKey {
    id: i64,
    /// Short public id (`key_` and ten hex digits), used in the console's
    /// links.
    sid: String,
    name: String,
    /// The prefix, first three and last four characters, e.g.
    /// `sk-fastllm-cEK...xAAA`. API keys made before kept only the last four.
    hint: String,
    enabled: bool,
    /// Unix seconds; `null` never expires.
    expires_at: Option<i64>,
    /// Unix seconds.
    created_at: i64,
    /// Unix seconds; written back every minute or so, so it lags slightly.
    last_used_at: Option<i64>,
    /// Its full key is kept and can be copied (`POST /api-keys/{id}/secret`);
    /// false for API keys made before keys were kept, which can be given a
    /// new key instead (`POST /api-keys/{id}/regenerate`).
    copyable: bool,
    /// Group ids the API key is limited to. An empty list means no upstream:
    /// its groups were deleted, or its account may use none.
    groups: Vec<i64>,
    /// The account that pays for this API key. Every API key has one.
    user_id: i64,
    /// The customer member who created the API key, whose quota it counts
    /// against; `null` for API keys the platform made.
    member_id: Option<i64>,
    /// The project it belongs to, whose budget it counts against; `null`:
    /// none.
    project_id: Option<i64>,
    /// micro-USD cap on this API key's total spend; `null`: none.
    spend_limit: Option<i64>,
    /// micro-USD spent so far (recent requests may still be settling).
    spent: i64,
    /// Most requests per minute; `null`: no limit.
    rpm_limit: Option<u32>,
    /// Most tokens (input plus output, cache reads excluded) per minute;
    /// `null`: no limit. The owning account's limits apply as well.
    tpm_limit: Option<u64>,
    /// Requests and tokens counted this minute.
    rate_now: RateNow,
    /// `day`, `week` or `month`; `null`: no period quota.
    period: Option<&'static str>,
    /// Cap per period, micro-USD.
    period_quota: Option<i64>,
    /// Spent in the current period, micro-USD (settled).
    period_spent: i64,
    /// Unix seconds when the current period ends; `null` without a period.
    period_ends_at: Option<i64>,
    /// What the API key did over the last 24 hours.
    usage: ApiKeyUsage,
}

/// What an API key or account has used of its per-minute limits in the
/// current calendar minute. Tokens include the estimates of requests still
/// in flight. Only counted while a limit is set; zero otherwise.
#[derive(Debug, Clone, Copy, Default, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct RateNow {
    requests: u32,
    tokens: u64,
}

impl RateNow {
    pub(super) async fn load(st: &AppState, scopes: &[fastllm_core::limits::Scope]) -> Vec<Self> {
        match st.rate_now(scopes).await {
            Ok(counts) => counts
                .into_iter()
                .map(|(requests, tokens)| Self { requests, tokens })
                .collect(),
            Err(error) => {
                // Rates are informational. Keep the console usable to fix
                // upstream settings or credentials during a Redis outage.
                tracing::warn!(%error, "reading request rate counters failed");
                vec![Self::default(); scopes.len()]
            }
        }
    }
}

/// An API key's requests over the last 24 hours.
#[derive(Debug, Clone, Default, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct ApiKeyUsage {
    requests: u64,
    failed: u64,
    /// micro-USD charged.
    cost: i64,
    input_tokens: u64,
    output_tokens: u64,
}

impl ApiKey {
    /// The API key as listed, with its period counted at `now` in `tz`.
    fn of(r: ApiKeyRecord, now: i64, tz: chrono::FixedOffset) -> Self {
        let q = fastllm_store::Quota {
            total: r.spend_limit,
            spent: r.spent,
            period: r.period_quota,
            period_spent: r.period_spent,
            period_start: r.period_start,
        };
        Self {
            period: r.period_quota.map(|(p, _)| p.as_str()),
            period_quota: r.period_quota.map(|(_, q)| q),
            period_spent: q.spent_this_period(now, tz),
            period_ends_at: r.period_quota.map(|(p, _)| p.end(now, tz)),
            ..Self::from(r)
        }
    }
}

impl From<ApiKeyRecord> for ApiKey {
    fn from(r: ApiKeyRecord) -> Self {
        Self {
            id: r.id,
            sid: r.sid,
            name: r.name,
            hint: r.hint,
            enabled: r.enabled,
            expires_at: r.expires_at,
            created_at: r.created_at,
            last_used_at: r.last_used_at,
            copyable: r.copyable,
            groups: match r.scope {
                ApiKeyScope::Groups(g) => g,
            },
            user_id: r.user_id.unwrap_or_default(),
            member_id: r.member_id,
            project_id: r.project_id,
            spend_limit: r.spend_limit,
            spent: r.spent,
            rpm_limit: r.rpm_limit,
            tpm_limit: r.tpm_limit,
            rate_now: RateNow::default(),
            period: None,
            period_quota: None,
            period_spent: 0,
            period_ends_at: None,
            usage: ApiKeyUsage::default(),
        }
    }
}

/// Body of `POST /api/admin/api-keys`.
#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateApiKeyRequest {
    name: String,
    /// Unix seconds; omit or `null` for an API key that never expires.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    expires_at: Option<i64>,
    /// Group ids the API key may use: at least one. An API key that may use
    /// every upstream can no longer be created.
    groups: Vec<i64>,
    /// The account that pays: only the caller's own, the signed-in
    /// admin's account, which is also what an omitted one means. An admin
    /// does not make API keys billed to another account; a customer's
    /// members make their own (`/portal/api-keys`).
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional))]
    user_id: Option<i64>,
    /// micro-USD cap on the API key's total spend.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    spend_limit: Option<i64>,
}

/// Response of `POST /api/admin/api-keys`.
#[derive(Debug, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct CreatedApiKeyResponse {
    api_key: ApiKey,
    /// The full secret. Also kept sealed, so it can be copied again
    /// (`POST /api-keys/{id}/secret`).
    secret: String,
}

impl CreatedApiKeyResponse {
    pub(super) fn new(api_key: ApiKey, secret: String) -> Self {
        Self { api_key, secret }
    }
}

/// Body of `PATCH /api/admin/api-keys/{id}`. Omitted fields are unchanged.
#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateApiKeyRequest {
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub(super) name: Option<String>,
    /// New expiry in Unix seconds, or `null` for never. Omit to keep it.
    #[serde(default, deserialize_with = "super::serde_util::present")]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    pub(super) expires_at: Option<Option<i64>>,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub(super) enabled: Option<bool>,
    /// New group ids, at least one. Omit to keep the current ones.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub(super) groups: Option<Vec<i64>>,
    /// Who pays cannot change: an API key stays billed to the account it
    /// was made for. Given, it must be that account.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub(super) user_id: Option<i64>,
    /// New spend cap in micro-USD, or `null` for none. Omit to keep it.
    #[serde(default, deserialize_with = "super::serde_util::present")]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    pub(super) spend_limit: Option<Option<i64>>,
    /// New requests-per-minute limit, or `null` for none. Omit to keep it.
    #[serde(default, deserialize_with = "super::serde_util::present")]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    pub(super) rpm_limit: Option<Option<u32>>,
    /// New tokens-per-minute limit, or `null` for none. Omit to keep it.
    #[serde(default, deserialize_with = "super::serde_util::present")]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    pub(super) tpm_limit: Option<Option<u64>>,
    /// New period quota, or `null` to remove it. Omit to keep it.
    #[serde(default, deserialize_with = "super::serde_util::present")]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    pub(super) period_quota: Option<Option<super::users::PeriodQuota>>,
}

pub(crate) fn scope_of(mut groups: Vec<i64>) -> ApiKeyScope {
    groups.sort_unstable();
    groups.dedup();
    ApiKeyScope::Groups(groups)
}

pub(super) async fn list(
    _: Admin,
    State(st): State<Arc<AppState>>,
) -> Result<Json<Vec<ApiKey>>, AdminError> {
    Ok(Json(views(&st, |_| true).await?))
}

/// An account or group with API keys, as the list's filters offer it.
#[derive(Debug, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct ApiKeyHolder {
    id: i64,
    name: String,
    /// API keys billed to the account, or bound to the group.
    api_keys: i64,
    /// An account's `personal` or `team`; `null` for a group.
    kind: Option<String>,
}

/// Where the `/api-keys/accounts` and `/api-keys/groups` searches look.
enum Holders {
    Accounts,
    Groups,
}

/// `?name=&offset=&limit=`: those whose name contains `name`, most API keys
/// first: a page (20 by default) after the first `offset`, so the filters
/// search and scroll rather than load everything.
async fn holders(
    st: &AppState,
    which: Holders,
    q: Option<&str>,
) -> Result<Json<Vec<ApiKeyHolder>>, AdminError> {
    let p = super::reports::params(q);
    let name = p.get("name").map(|n| n.trim()).filter(|n| !n.is_empty());
    let number = |key: &str, default: u32| match p.get(key) {
        None => Ok(default),
        Some(n) => n
            .parse()
            .map_err(|_| AdminError::BadRequest(format!("`{key}` must be a whole number"))),
    };
    let (offset, limit) = (number("offset", 0)?, number("limit", 20)?);
    let keys = st.api_keys();
    let rows = match which {
        Holders::Accounts => keys.accounts(name, offset, limit).await,
        Holders::Groups => keys.groups(name, offset, limit).await,
    }
    .map_err(store_error)?;
    Ok(Json(
        rows.into_iter()
            .map(|h| ApiKeyHolder {
                id: h.id,
                name: h.name,
                api_keys: h.api_keys,
                kind: h.kind,
            })
            .collect(),
    ))
}

/// `GET /api/admin/api-keys/accounts?name=&offset=&limit=`: accounts API
/// keys are billed to, for the list's account filter.
pub(super) async fn accounts(
    _: Admin,
    State(st): State<Arc<AppState>>,
    RawQuery(q): RawQuery,
) -> Result<Json<Vec<ApiKeyHolder>>, AdminError> {
    holders(&st, Holders::Accounts, q.as_deref()).await
}

/// `GET /api/admin/api-keys/groups?name=&offset=&limit=`: groups API keys
/// are bound to, for the list's group filter.
pub(super) async fn groups(
    _: Admin,
    State(st): State<Arc<AppState>>,
    RawQuery(q): RawQuery,
) -> Result<Json<Vec<ApiKeyHolder>>, AdminError> {
    holders(&st, Holders::Groups, q.as_deref()).await
}

/// The API keys `keep` selects, with their last day's usage, newest first.
pub(super) async fn views(
    st: &AppState,
    keep: impl Fn(&ApiKeyRecord) -> bool,
) -> Result<Vec<ApiKey>, AdminError> {
    let mut api_keys = st.api_keys().list().await.map_err(store_error)?;
    api_keys.retain(|t| keep(t));
    let since = fastllm_core::clock::unix_millis() - crate::admin::USAGE_WINDOW_MS;
    let (now, tz) = (fastllm_core::clock::unix_secs(), st.time_zone());
    let usage: std::collections::HashMap<i64, fastllm_store::ApiKeyUsage> = st
        .request_logs()
        .usage_by_api_key(since)
        .await
        .map_err(store_error)?
        .into_iter()
        .map(|u| (u.api_key_id, u))
        .collect();
    let scopes: Vec<_> = api_keys
        .iter()
        .map(|t| fastllm_core::limits::Scope::ApiKey(t.id))
        .collect();
    let rates = RateNow::load(st, &scopes).await;
    Ok(api_keys
        .into_iter()
        .zip(rates)
        .map(|(t, rate_now)| {
            let u = usage.get(&t.id).map(|u| ApiKeyUsage {
                requests: u.requests,
                failed: u.failed,
                cost: u.cost,
                input_tokens: u.input_tokens,
                output_tokens: u.output_tokens,
            });
            ApiKey {
                usage: u.unwrap_or_default(),
                rate_now,
                ..ApiKey::of(t, now, tz)
            }
        })
        .collect())
}

/// The API key as recorded in the audit log: its settings, not its usage or
/// when it was last used (those change on their own).
pub(super) fn audit_view(t: &ApiKey) -> Option<serde_json::Value> {
    let mut v = snapshot(t)?;
    if let Some(o) = v.as_object_mut() {
        for k in [
            "usage",
            "rate_now",
            "last_used_at",
            "spent",
            "period_spent",
            "period_ends_at",
        ] {
            o.remove(k);
        }
    }
    Some(v)
}

pub(super) async fn create(
    who: Admin,
    State(st): State<Arc<AppState>>,
    body: Result<Json<CreateApiKeyRequest>, JsonRejection>,
) -> Result<Response, AdminError> {
    let Json(body) = body.map_err(|e| AdminError::BadRequest(e.body_text()))?;
    if body.spend_limit.is_some_and(|l| l < 0) {
        return Err(AdminError::BadRequest(
            "spend_limit cannot be negative".into(),
        ));
    }
    // Always the caller's own account.
    let Some(identity) = who.identity else {
        return Err(AdminError::BadRequest(
            "sign in to create an API key: it is billed to your own account".into(),
        ));
    };
    let account = st
        .members()
        .admin_account(identity)
        .await
        .map_err(store_error)?;
    if body.user_id.is_some_and(|u| u != account) {
        return Err(AdminError::Forbidden(
            "an API key is created for your own account only".into(),
        ));
    }
    let created = new_api_key(
        &st,
        NewApiKey {
            name: &body.name,
            expires_at: body.expires_at,
            groups: body.groups,
            account,
            spend_limit: body.spend_limit,
            member: None,
        },
    )
    .await?;
    tracing::info!(api_key = created.record.id, name = %created.record.name, "API key created");
    let view = ApiKey::of(
        created.record,
        fastllm_core::clock::unix_secs(),
        st.time_zone(),
    );
    audit(
        &st,
        &who,
        "api_key.create",
        "api_key",
        Some(view.id),
        None,
        audit_view(&view),
    )
    .await;
    let body = CreatedApiKeyResponse {
        api_key: view,
        secret: created.api_key,
    };
    Ok((StatusCode::CREATED, Json(body)).into_response())
}

/// An API key to create.
pub(super) struct NewApiKey<'a> {
    pub(super) name: &'a str,
    pub(super) expires_at: Option<i64>,
    pub(super) groups: Vec<i64>,
    /// Who pays.
    pub(super) account: i64,
    pub(super) spend_limit: Option<i64>,
    /// The customer member creating it.
    pub(super) member: Option<i64>,
}

/// Creates an API key, billed to its account and member, and reloads the
/// relay's snapshot. Nothing is left behind when a step fails (e.g. a
/// group outside the account's).
pub(super) async fn new_api_key(
    st: &AppState,
    t: NewApiKey<'_>,
) -> Result<fastllm_store::CreatedApiKey, AdminError> {
    if t.spend_limit.is_some_and(|l| l < 0) {
        return Err(AdminError::BadRequest(
            "spend_limit cannot be negative".into(),
        ));
    }
    let api_keys = st.api_keys();
    let mut created = api_keys
        .create_scoped(t.name, t.expires_at, &scope_of(t.groups), t.account)
        .await
        .map_err(store_error)?;
    let id = created.record.id;
    let owned = match t.member {
        Some(m) => api_keys.set_member(id, m).await,
        None => Ok(()),
    };
    let owned = match owned {
        Ok(()) if t.spend_limit.is_some() => {
            api_keys
                .set_scope_and_owner(id, None, Some((t.account, t.spend_limit)))
                .await
        }
        other => other,
    };
    if let Err(e) = owned {
        // Do not leave behind an API key the caller did not ask for.
        let _ = api_keys.delete(id).await;
        return Err(store_error(e));
    }
    created.record = api_keys
        .list()
        .await
        .map_err(store_error)?
        .into_iter()
        .find(|r| r.id == id)
        .ok_or_else(|| AdminError::NotFound(format!("API key {id} not found")))?;
    super::reload_api_keys(st).await?;
    Ok(created)
}

pub(super) async fn update(
    who: Admin,
    State(st): State<Arc<AppState>>,
    Path(id): Path<i64>,
    body: Result<Json<UpdateApiKeyRequest>, JsonRejection>,
) -> Result<Json<ApiKey>, AdminError> {
    let Json(body) = body.map_err(|e| AdminError::BadRequest(e.body_text()))?;
    Ok(Json(apply_update(&st, &who, id, body).await?))
}

/// Applies `body` to API key `id` and records it.
pub(super) async fn apply_update(
    st: &AppState,
    who: &Admin,
    id: i64,
    body: UpdateApiKeyRequest,
) -> Result<ApiKey, AdminError> {
    if body.name.is_none()
        && body.expires_at.is_none()
        && body.enabled.is_none()
        && body.groups.is_none()
        && body.user_id.is_none()
        && body.spend_limit.is_none()
        && body.rpm_limit.is_none()
        && body.tpm_limit.is_none()
        && body.period_quota.is_none()
    {
        return Err(AdminError::BadRequest("nothing to update".into()));
    }
    if body.spend_limit.flatten().is_some_and(|l| l < 0) {
        return Err(AdminError::BadRequest(
            "spend_limit cannot be negative".into(),
        ));
    }
    let api_keys = st.api_keys();
    let before = find(st, id).await?;
    if body.user_id.is_some_and(|u| u != before.user_id) {
        return Err(AdminError::BadRequest(
            "who pays for an API key cannot change; make a new one for that account".into(),
        ));
    }
    // Groups and owner first, together: either can fail (an unknown
    // group, one outside the account's), and then nothing has changed.
    let owner = (body.user_id.is_some() || body.spend_limit.is_some()).then(|| {
        (
            body.user_id.unwrap_or(before.user_id),
            body.spend_limit.unwrap_or(before.spend_limit),
        )
    });
    let scope = body.groups.map(scope_of);
    if scope.is_some() || owner.is_some() {
        api_keys
            .set_scope_and_owner(id, scope.as_ref(), owner)
            .await
            .map_err(store_error)?;
    }
    if let Some(name) = &body.name {
        api_keys.rename(id, name).await.map_err(store_error)?;
    }
    if let Some(expiry) = body.expires_at {
        api_keys.set_expiry(id, expiry).await.map_err(store_error)?;
    }
    if let Some(rpm) = body.rpm_limit {
        api_keys.set_rpm_limit(id, rpm).await.map_err(store_error)?;
    }
    if let Some(tpm) = body.tpm_limit {
        api_keys.set_tpm_limit(id, tpm).await.map_err(store_error)?;
    }
    if let Some(pq) = body.period_quota {
        api_keys
            .set_period_quota(id, pq.map(super::users::PeriodQuota::to_store))
            .await
            .map_err(store_error)?;
    }
    if let Some(enabled) = body.enabled {
        api_keys
            .set_enabled(id, enabled)
            .await
            .map_err(store_error)?;
    }
    let record = api_keys
        .list()
        .await
        .map_err(store_error)?
        .into_iter()
        .find(|t| t.id == id)
        .ok_or_else(|| AdminError::NotFound(format!("API key {id} not found")))?;
    super::reload_api_keys(st).await?;
    tracing::info!(api_key = id, "API key updated");
    let view = ApiKey::of(record, fastllm_core::clock::unix_secs(), st.time_zone());
    audit(
        st,
        who,
        "api_key.update",
        "api_key",
        Some(id),
        audit_view(&before),
        audit_view(&view),
    )
    .await;
    Ok(view)
}

pub(super) async fn find(st: &AppState, id: i64) -> Result<ApiKey, AdminError> {
    st.api_keys()
        .list()
        .await
        .map_err(store_error)?
        .into_iter()
        .find(|t| t.id == id)
        .map(|t| ApiKey::of(t, fastllm_core::clock::unix_secs(), st.time_zone()))
        .ok_or_else(|| AdminError::NotFound(format!("API key {id} not found")))
}

/// `GET /api/admin/api-keys/{id}/models`: conversation models the key can
/// route to. An existing inactive key has no callable models.
pub(super) async fn models(
    _: Admin,
    State(st): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> Result<Json<ModelsByProtocol>, AdminError> {
    if let Some(models) = st.api_key_models_by_protocol(id) {
        return Ok(Json(models));
    }
    if !st.api_keys().exists(id).await.map_err(store_error)? {
        return Err(AdminError::NotFound(format!("API key {id} not found")));
    }
    Ok(Json(ModelsByProtocol::new()))
}

pub(super) type ModelsByProtocol = std::collections::BTreeMap<&'static str, Vec<String>>;

pub(super) async fn delete(
    who: Admin,
    State(st): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> Result<StatusCode, AdminError> {
    remove(&st, &who, id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Deletes API key `id` and records it.
pub(super) async fn remove(st: &AppState, who: &Admin, id: i64) -> Result<(), AdminError> {
    let before = find(st, id).await?;
    st.api_keys().delete(id).await.map_err(store_error)?;
    super::reload_api_keys(st).await?;
    tracing::info!(api_key = id, "API key deleted");
    audit(
        st,
        who,
        "api_key.delete",
        "api_key",
        Some(id),
        audit_view(&before),
        None,
    )
    .await;
    Ok(())
}

/// Body of `POST /api/admin/api-keys/{id}/secret`: the API key's full secret,
/// to copy. `null` for an API key made before secrets were kept; such a api_key
/// can only be replaced.
#[derive(Debug, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct ApiKeySecret {
    secret: Option<String>,
}

/// Reads API key `id`'s secret for `who`, and records that they did: a
/// copied secret is as good as a new one, so who took it is worth
/// knowing.
pub(super) async fn reveal(
    st: &AppState,
    who: &Admin,
    id: i64,
) -> Result<ApiKeySecret, AdminError> {
    let secret = st.api_keys().secret(id).await.map_err(store_error)?;
    if secret.is_some() {
        audit(st, who, "api_key.reveal", "api_key", Some(id), None, None).await;
    }
    Ok(ApiKeySecret { secret })
}

/// `POST /api/admin/api-keys/{id}/secret`. A POST, not a GET: it is audited,
/// needs write access to API keys, and must not be cached.
pub(super) async fn secret(
    who: Admin,
    State(st): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> Result<Json<ApiKeySecret>, AdminError> {
    Ok(Json(reveal(&st, &who, id).await?))
}

/// Gives API key `id` a new key for `who` and records it. The old key stops
/// working once routing reloads, which this does before answering.
pub(super) async fn rotate(
    st: &AppState,
    who: &Admin,
    id: i64,
) -> Result<CreatedApiKeyResponse, AdminError> {
    let before = st.api_keys().list().await.map_err(store_error)?;
    let before = before.into_iter().find(|t| t.id == id).map(ApiKey::from);
    let created = st.api_keys().regenerate(id).await.map_err(store_error)?;
    super::reload_api_keys(st).await?;
    let view = ApiKey::from(created.record);
    audit(
        st,
        who,
        "api_key.regenerate",
        "api_key",
        Some(id),
        before.as_ref().and_then(audit_view),
        audit_view(&view),
    )
    .await;
    Ok(CreatedApiKeyResponse::new(view, created.api_key))
}

/// `POST /api/admin/api-keys/{id}/regenerate`: a new key for the API key, shown
/// once here and copyable later; the old key stops working.
pub(super) async fn regenerate(
    who: Admin,
    State(st): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> Result<Json<CreatedApiKeyResponse>, AdminError> {
    Ok(Json(rotate(&st, &who, id).await?))
}

/// `GET /api/admin/api-keys/{id}/history`: the API key's audit entries, newest
/// first; still answers after the API key is deleted.
pub(super) async fn history(
    _: Admin,
    State(st): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> Result<Json<Vec<super::logs::AuditEntryView>>, AdminError> {
    let rows = st
        .audit_log()
        .list(&fastllm_store::AuditQuery {
            object_type: vec!["api_key".into()],
            object_id: Some(id),
            limit: 500,
            ..Default::default()
        })
        .await
        .map_err(store_error)?;
    Ok(Json(
        rows.into_iter()
            .map(super::logs::AuditEntryView::from)
            .collect(),
    ))
}
