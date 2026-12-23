//! `/api/admin/portal`: a customer account's own console.
//!
//! A customer signs in like a platform member does and lands here. Every
//! handler takes a [`Customer`]: someone acting in the account their
//! request names, who is a member of it. They see its API keys and members,
//! never another account's. What their role allows is
//! `fastllm_core::access::account_allows`; a personal account has no
//! members besides its owner.
//!
//! The account's billing, balance, account quota and groups are the
//! platform's to configure. Account managers can redeem balance codes. API keys here are
//! billed to the account, count against the member who made them, and may
//! only use the account's groups (the store refuses any other).

use std::sync::Arc;

use axum::Json;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, RawQuery, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use fastllm_core::access::{AccountKind, PortalAction};
use fastllm_store::MemberRole;
use serde::{Deserialize, Serialize};

use super::account_members::{
    AccountMember, CreateAccountMemberRequest, UpdateAccountMemberRequest, customer_member,
    customer_role,
};
use super::api_keys::{ApiKey, CreatedApiKeyResponse, NewApiKey, UpdateApiKeyRequest};
use super::error::store_error;
use super::users::PeriodQuota;
use super::{AdminError, Customer};
use crate::state::AppState;

/// The signed-in member's account, as its members see it.
#[derive(Debug, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct PortalAccount {
    org_id: Option<i64>,
    id: i64,
    name: String,
    /// `personal` (its owner alone) or `team`.
    kind: &'static str,
    /// People in the account.
    members: u32,
    /// Most people it may have; `null`: no limit. Set by the platform.
    member_limit: Option<u32>,
    enabled: bool,
    /// `prepaid` or `postpaid`.
    billing: &'static str,
    /// micro-USD: paid in minus spent, the same running account whatever
    /// the billing. Prepaid: what is left. Postpaid: negative is owed,
    /// positive is credit the next requests use first.
    balance: i64,
    /// Lifetime spend, micro-USD.
    spent: i64,
    /// The account's lifetime cap, micro-USD; `null`: none.
    quota: Option<i64>,
    period: Option<&'static str>,
    period_quota: Option<i64>,
    period_spent: i64,
    period_ends_at: Option<i64>,
    /// The groups the account's API keys may use.
    groups: Vec<PortalGroup>,
    /// The signed-in member, with their quota.
    me: AccountMember,
}

/// A group an account may use: what its members need to pick one.
#[derive(Debug, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct PortalGroup {
    id: i64,
    name: String,
    description: Option<String>,
    /// Price multiplier in parts per million (1 000 000 is 1x): the one
    /// the group charges this account.
    price_ratio: i64,
    /// The models an API key limited to this group can ask for now, in
    /// any protocol, each once: the newest releases first.
    models: Vec<String>,
}

/// Body of `POST /api/admin/portal/api-keys`.
#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub(crate) struct PortalCreateApiKeyRequest {
    name: String,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    expires_at: Option<i64>,
    /// Group ids, at least one, all among the account's.
    groups: Vec<i64>,
    /// micro-USD cap on the API key's total spend.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    spend_limit: Option<i64>,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    period_quota: Option<PeriodQuota>,
    /// The team account's own API key, not the member's: for a service.
    /// It counts against no member's quota and stays when the member who
    /// made it leaves; only those who manage every API key in the account
    /// (owners and admins) may make or change it. A personal account has
    /// only its owner, so the choice does not arise there.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional, as = "Option<bool>"))]
    shared: bool,
    /// The project it belongs to, whose budget it counts against: one the
    /// account's team is given, enabled. Set now or never.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    project: Option<i64>,
}

/// Body of `PATCH /api/admin/portal/api-keys/{id}`. Omitted fields are
/// unchanged. Who pays is not among them: always the account.
#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub(crate) struct PortalUpdateApiKeyRequest {
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional))]
    name: Option<String>,
    #[serde(default, deserialize_with = "super::serde_util::present")]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    expires_at: Option<Option<i64>>,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional))]
    enabled: Option<bool>,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional))]
    groups: Option<Vec<i64>>,
    #[serde(default, deserialize_with = "super::serde_util::present")]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    spend_limit: Option<Option<i64>>,
    #[serde(default, deserialize_with = "super::serde_util::present")]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    period_quota: Option<Option<PeriodQuota>>,
}

/// What one model costs an API key bound to some of the account's groups.
/// Customers see prices, not the platform's upstreams.
#[derive(Debug, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct PortalModelPrice {
    pub(crate) model: String,
    /// Price ratio, parts per million; where it depends on which upstream
    /// serves, the lowest, and `ratio_max` the highest.
    pub(crate) ratio: i64,
    pub(crate) ratio_max: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional, type = "\"CNY\""))]
    pub(crate) currency: Option<&'static str>,
    /// Millionths of the quoted currency per million tokens after the ratio;
    /// `null` when the model has no price.
    pub(crate) input: Option<i64>,
    pub(crate) output: Option<i64>,
}

/// `GET /api/admin/portal/reach?groups=1,2`: the models an API key bound
/// to those groups could use, and what each costs: for the new API key
/// dialog, before the key exists. Every group must be one the account
/// may use.
pub(super) async fn reach(
    me: Customer,
    State(st): State<Arc<AppState>>,
    RawQuery(q): RawQuery,
) -> Result<Json<Vec<PortalModelPrice>>, AdminError> {
    let p = super::reports::params(q.as_deref());
    let mut groups = Vec::new();
    for g in p
        .get("groups")
        .map(String::as_str)
        .unwrap_or("")
        .split(',')
        .map(str::trim)
        .filter(|g| !g.is_empty())
    {
        groups.push(
            g.parse::<i64>()
                .map_err(|_| AdminError::BadRequest(format!("`{g}` is not a group id")))?,
        );
    }
    let allowed = st
        .accounts()
        .usable_groups(me.account)
        .await
        .map_err(store_error)?;
    if let Some(bad) = groups.iter().find(|g| allowed.binary_search(g).is_err()) {
        return Err(AdminError::BadRequest(format!(
            "the account may not use group {bad}"
        )));
    }
    Ok(Json(st.model_prices(me.account, &groups)))
}

/// `GET /api/admin/portal/account`.
pub(super) async fn account(
    me: Customer,
    State(st): State<Arc<AppState>>,
) -> Result<Json<PortalAccount>, AdminError> {
    let a = st.accounts().user(me.account).await.map_err(store_error)?;
    let allowed = st
        .accounts()
        .usable_groups(me.account)
        .await
        .map_err(store_error)?;
    // The ratio each group charges this account: its own or its
    // organization's where set.
    let own = st
        .accounts()
        .group_ratios_for(me.account)
        .await
        .map_err(store_error)?;
    let groups = st
        .groups()
        .list()
        .await
        .map_err(store_error)?
        .into_iter()
        .filter(|g| allowed.binary_search(&g.id).is_ok())
        .map(|g| PortalGroup {
            models: st.group_models(g.id),
            price_ratio: own.get(&g.id).copied().unwrap_or(g.price_ratio),
            id: g.id,
            name: g.name,
            description: g.description,
        })
        .collect();
    let everyone = super::account_members::account_members(&st, me.account).await?;
    let members = u32::try_from(everyone.len()).unwrap_or(u32::MAX);
    let mine = everyone
        .into_iter()
        .find(|m| m.id() == me.id)
        .ok_or_else(|| AdminError::NotFound("member not found".into()))?;
    let (now, tz) = (fastllm_core::clock::unix_secs(), st.time_zone());
    let period = a.quota.period;
    Ok(Json(PortalAccount {
        org_id: a.org_id,
        id: a.id,
        enabled: a.enabled,
        billing: a.billing.as_str(),
        balance: a.balance,
        spent: a.spent,
        quota: a.quota.total,
        period: period.map(|(p, _)| p.as_str()),
        period_quota: period.map(|(_, q)| q),
        period_spent: a.quota.spent_this_period(now, tz),
        period_ends_at: period.map(|(p, _)| p.end(now, tz)),
        name: a.name,
        kind: a.kind.as_str(),
        members,
        member_limit: a.member_limit,
        groups,
        me: mine,
    }))
}

/// `GET /api/admin/portal/api-keys`: the account's API keys, or only the
/// member's own when their role sees no more.
pub(super) async fn list_api_keys(
    me: Customer,
    State(st): State<Arc<AppState>>,
) -> Result<Json<Vec<ApiKey>>, AdminError> {
    let all = fastllm_core::access::account_allows(me.role, me.kind, PortalAction::SeeAllApiKeys);
    let views = super::api_keys::views(&st, |t| {
        t.user_id == Some(me.account) && (all || t.member_id == Some(me.id))
    })
    .await?;
    Ok(Json(views))
}

/// `POST /api/admin/portal/api-keys`: an API key billed to the account and
/// counted against the member.
pub(super) async fn create_api_key(
    me: Customer,
    State(st): State<Arc<AppState>>,
    body: Result<Json<PortalCreateApiKeyRequest>, JsonRejection>,
) -> Result<Response, AdminError> {
    me.require(PortalAction::WriteOwnApiKeys)?;
    let Json(body) = body.map_err(|e| AdminError::BadRequest(e.body_text()))?;
    if body.shared {
        if me.kind != AccountKind::Team {
            return Err(AdminError::BadRequest(
                "only a team account has API keys of its own; a personal account's are its owner's"
                    .into(),
            ));
        }
        me.require(PortalAction::WriteAllApiKeys)?;
    }
    let created = super::api_keys::new_api_key(
        &st,
        NewApiKey {
            name: &body.name,
            expires_at: body.expires_at,
            groups: body.groups,
            account: me.account,
            spend_limit: body.spend_limit,
            member: (!body.shared).then_some(me.id),
        },
    )
    .await?;
    let id = created.record.id;
    if let Some(project) = body.project {
        if let Err(e) = st.api_keys().set_project(id, project).await {
            let _ = st.api_keys().delete(id).await;
            st.reload_api_keys().await.map_err(AdminError::internal)?;
            return Err(store_error(e));
        }
        st.reload_api_keys().await.map_err(AdminError::internal)?;
    }
    if let Some(pq) = body.period_quota {
        let set = st
            .api_keys()
            .set_period_quota(id, Some(pq.to_store()))
            .await;
        if let Err(e) = set {
            let _ = st.api_keys().delete(id).await;
            return Err(store_error(e));
        }
        st.reload_api_keys().await.map_err(AdminError::internal)?;
    }
    let view = super::api_keys::find(&st, id).await?;
    tracing::info!(
        api_key = id,
        account = me.account,
        "API key created in the portal"
    );
    super::audit(
        &st,
        &me.by,
        "api_key.create",
        "api_key",
        Some(id),
        None,
        super::api_keys::audit_view(&view),
    )
    .await;
    let body = CreatedApiKeyResponse::new(view, created.api_key);
    Ok((StatusCode::CREATED, Json(body)).into_response())
}

/// Refuses unless API key `id` is in the member's account and theirs to
/// change: their own, or anyone's (the account's own included) for roles
/// that manage every API key.
async fn writable_api_key(st: &AppState, me: &Customer, id: i64) -> Result<(), AdminError> {
    let member = st
        .api_keys()
        .member_in_account(id, me.account)
        .await
        .map_err(store_error)?
        .ok_or_else(|| AdminError::NotFound(format!("API key {id} not found")))?;
    if member == Some(me.id) {
        return me.require(PortalAction::WriteOwnApiKeys);
    }
    me.require(PortalAction::WriteAllApiKeys)
}

/// Models for a key visible in the member's API key list, grouped by protocol.
pub(super) async fn api_key_models(
    me: Customer,
    State(st): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> Result<Json<super::api_keys::ModelsByProtocol>, AdminError> {
    let member = st
        .api_keys()
        .member_in_account(id, me.account)
        .await
        .map_err(store_error)?;
    let all = fastllm_core::access::account_allows(me.role, me.kind, PortalAction::SeeAllApiKeys);
    if !member.is_some_and(|owner| all || owner == Some(me.id)) {
        return Err(AdminError::NotFound(format!("API key {id} not found")));
    }
    Ok(Json(st.api_key_models_by_protocol(id).unwrap_or_default()))
}

/// `PATCH /api/admin/portal/api-keys/{id}`.
pub(super) async fn update_api_key(
    me: Customer,
    State(st): State<Arc<AppState>>,
    Path(id): Path<i64>,
    body: Result<Json<PortalUpdateApiKeyRequest>, JsonRejection>,
) -> Result<Json<ApiKey>, AdminError> {
    let Json(body) = body.map_err(|e| AdminError::BadRequest(e.body_text()))?;
    writable_api_key(&st, &me, id).await?;
    let update = UpdateApiKeyRequest {
        name: body.name,
        expires_at: body.expires_at,
        enabled: body.enabled,
        groups: body.groups,
        user_id: None,
        spend_limit: body.spend_limit,
        rpm_limit: None,
        tpm_limit: None,
        period_quota: body.period_quota,
    };
    Ok(Json(
        super::api_keys::apply_update(&st, &me.by, id, update).await?,
    ))
}

/// `POST /api/admin/portal/api-keys/{id}/secret`: an API key the member may
/// change, copied again.
pub(super) async fn api_key_secret(
    me: Customer,
    State(st): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> Result<Json<super::api_keys::ApiKeySecret>, AdminError> {
    writable_api_key(&st, &me, id).await?;
    Ok(Json(super::api_keys::reveal(&st, &me.by, id).await?))
}

/// `POST /api/admin/portal/api-keys/{id}/regenerate`: a new key for a api_key
/// the member may change.
pub(super) async fn regenerate_api_key(
    me: Customer,
    State(st): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> Result<Json<CreatedApiKeyResponse>, AdminError> {
    writable_api_key(&st, &me, id).await?;
    Ok(Json(super::api_keys::rotate(&st, &me.by, id).await?))
}

/// `DELETE /api/admin/portal/api-keys/{id}`.
pub(super) async fn delete_api_key(
    me: Customer,
    State(st): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> Result<StatusCode, AdminError> {
    writable_api_key(&st, &me, id).await?;
    super::api_keys::remove(&st, &me.by, id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `GET /api/admin/portal/history?before=&limit=`: the team's changes,
/// for its owners and admins.
pub(super) async fn history(
    me: Customer,
    State(st): State<Arc<AppState>>,
    q: RawQuery,
) -> Result<Json<Vec<super::logs::AuditEntryView>>, AdminError> {
    me.require(PortalAction::SeeHistory)?;
    Ok(Json(
        super::logs::account_history(&st, me.account, q.0.as_deref(), true).await?,
    ))
}

/// `GET /api/admin/portal/members`: the account's members.
pub(super) async fn list_members(
    me: Customer,
    State(st): State<Arc<AppState>>,
) -> Result<Json<Vec<AccountMember>>, AdminError> {
    me.require(PortalAction::SeeMembers)?;
    Ok(Json(
        super::account_members::account_members(&st, me.account).await?,
    ))
}

/// Refuses unless the member may manage members, and owners when one of
/// `roles` (the target's now and after) is an owner.
fn manage_check(me: &Customer, roles: &[Option<MemberRole>]) -> Result<(), AdminError> {
    me.require(PortalAction::ManageMembers)?;
    if roles.contains(&Some(MemberRole::Owner)) {
        me.require(PortalAction::ManageOwners)?;
    }
    Ok(())
}

/// `POST /api/admin/portal/members`: a team's owner or admin adds
/// someone at once, with a new login they make here (a username and a
/// starting password, which they hand over), rather than by an
/// invitation. An existing login cannot be pulled in this way: its
/// owner joins by invitation. The account's seat limit applies, and only
/// owners may add owners.
pub(super) async fn create_member(
    me: Customer,
    State(st): State<Arc<AppState>>,
    body: Result<Json<CreateAccountMemberRequest>, JsonRejection>,
) -> Result<Response, AdminError> {
    let Json(body) = body.map_err(|e| AdminError::BadRequest(e.body_text()))?;
    manage_check(&me, &[Some(customer_role(&body.role)?)])?;
    if !body.makes_login() {
        return Err(AdminError::BadRequest(
            "give a password: a new login is made for them; someone who already has one joins by invitation"
                .into(),
        ));
    }
    let view = super::account_members::create_account_member(&st, &me.by, me.account, body).await?;
    Ok((StatusCode::CREATED, Json(view)).into_response())
}

/// A free username and a password, for adding someone with a new login.
#[derive(Debug, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct SuggestedMemberLogin {
    username: String,
    password: String,
}

impl SuggestedMemberLogin {
    /// A username nobody has and a new password.
    pub(super) async fn fresh(st: &AppState) -> Result<Self, AdminError> {
        Ok(Self {
            username: st.members().suggest_username().await.map_err(store_error)?,
            password: fastllm_store::suggest_password().map_err(AdminError::internal)?,
        })
    }
}

/// `GET /api/admin/portal/logins/suggest`: a free username and a fresh
/// password for someone to add. Nothing is reserved: saving checks the
/// name again.
pub(super) async fn suggest_member_login(
    me: Customer,
    State(st): State<Arc<AppState>>,
) -> Result<Response, AdminError> {
    me.require(PortalAction::ManageMembers)?;
    let mut res = Json(SuggestedMemberLogin::fresh(&st).await?).into_response();
    // A password: never cached.
    res.headers_mut().insert(
        axum::http::header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-store"),
    );
    Ok(res)
}

/// `GET /api/admin/portal/logins/check?username=`: whether a username is
/// free, as the platform's check.
pub(super) async fn check_member_login(
    me: Customer,
    st: State<Arc<AppState>>,
    q: axum::extract::RawQuery,
) -> Result<Json<super::users::LoginCheck>, AdminError> {
    me.require(PortalAction::ManageMembers)?;
    super::users::login_check(&st, q).await
}

/// `PATCH /api/admin/portal/members/{id}`.
pub(super) async fn update_member(
    me: Customer,
    State(st): State<Arc<AppState>>,
    Path(id): Path<i64>,
    body: Result<Json<UpdateAccountMemberRequest>, JsonRejection>,
) -> Result<Json<AccountMember>, AdminError> {
    let Json(body) = body.map_err(|e| AdminError::BadRequest(e.body_text()))?;
    let target = customer_member(&st, me.account, id).await?;
    let new_role = body.role.as_deref().map(customer_role).transpose()?;
    manage_check(&me, &[Some(target.role), new_role])?;
    Ok(Json(
        super::account_members::update_account_member(&st, &me.by, me.account, id, body).await?,
    ))
}

/// `DELETE /api/admin/portal/members/{id}`: removes someone from the
/// account. Their other accounts are not touched.
pub(super) async fn delete_member(
    me: Customer,
    State(st): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> Result<StatusCode, AdminError> {
    let target = customer_member(&st, me.account, id).await?;
    manage_check(&me, &[Some(target.role)])?;
    super::account_members::delete_account_member(&st, &me.by, me.account, id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `DELETE /api/admin/portal/membership`: leaves the account. The last
/// owner cannot (the store refuses), and nobody leaves their own personal
/// account: it would be left with no one.
pub(super) async fn leave(
    me: Customer,
    State(st): State<Arc<AppState>>,
) -> Result<StatusCode, AdminError> {
    if me.kind == AccountKind::Personal {
        return Err(AdminError::BadRequest(
            "this is your personal account; you cannot leave it".into(),
        ));
    }
    st.settle_billing().await.map_err(AdminError::internal)?;
    st.members().delete(me.id).await.map_err(store_error)?;
    st.reload_api_keys().await.map_err(AdminError::internal)?;
    super::audit(
        &st,
        &me.by,
        "member.leave",
        "member",
        Some(me.id),
        None,
        None,
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}
