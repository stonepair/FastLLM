//! `/api/admin/me`: whoever is signed in, their identity and every
//! account they are in.

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use axum::extract::rejection::JsonRejection;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use fastllm_core::access::AccountKind;
use fastllm_store::MemberRecord;
use serde::{Deserialize, Serialize};

use super::error::store_error;
use super::members::{Member, hash};
use super::{AdminError, Caller, audit};
use crate::state::AppState;

/// Who is signed in, for the console.
#[derive(Debug, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct Me {
    /// The identity, as a member view.
    member: Option<Member>,
    /// The platform role of a platform identity, else `null`. A customer's
    /// role depends on the account: see `accounts`.
    platform_role: Option<&'static str>,
    /// Every customer account the identity is in, by name. Empty for the
    /// platform's, and for someone not yet in any.
    accounts: Vec<MeMembership>,
    /// The customer account this request acts in: the one named in
    /// `X-Fastllm-Account`, or an access token's own. `null` on the
    /// platform or when none is named.
    current: Option<MeMembership>,
    /// Whether the platform has members yet. Until it does, the admin
    /// token is the only way in, and the console offers to create one.
    has_members: bool,
    /// Whether this person may create accounts of their own.
    can_create_accounts: bool,
    /// Whether those may be team accounts (`customers_create_teams`).
    can_create_teams: bool,
    /// The organizations the person runs or is in through a team, by
    /// name. Empty for the platform's.
    orgs: Vec<super::orgs::MyOrg>,
}

/// One of the signed-in identity's accounts.
#[derive(Debug, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct MeMembership {
    /// The account's id: what to send in `X-Fastllm-Account`.
    account_id: i64,
    account_name: String,
    /// `personal` or `team`.
    kind: &'static str,
    /// `owner`, `admin`, `member` or `viewer`.
    role: &'static str,
    /// A disabled membership is listed, but cannot be used.
    enabled: bool,
    /// People in the account, the signed-in one included.
    members: u32,
}

/// The account the signed-in person's requests are billed to, as they
/// see it in the header: their own figures and nothing of anyone else's.
#[derive(Debug, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct MyAccount {
    id: i64,
    name: String,
    /// `personal` or `team`.
    kind: &'static str,
    enabled: bool,
    /// `prepaid` or `postpaid`.
    billing: &'static str,
    /// micro-USD: paid in minus spent, the same running account whatever
    /// the billing. Prepaid: what is left. Postpaid: negative is owed,
    /// positive is credit the next requests use first.
    balance: i64,
    /// Lifetime spend, micro-USD.
    spent: i64,
    /// Lifetime cap, micro-USD; `null`: none.
    quota: Option<i64>,
    /// `day`, `week` or `month`; `null`: no period quota.
    period: Option<&'static str>,
    period_quota: Option<i64>,
    /// Spent in the current period, micro-USD.
    period_spent: i64,
    /// Unix seconds when the current period ends.
    period_ends_at: Option<i64>,
}

/// Body of `POST /api/admin/me/accounts`: an account of one's own.
#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateAccountRequest {
    name: String,
    /// `personal` or `team`.
    kind: String,
}

/// Body of `PATCH /api/admin/me`: someone changes their own display name
/// or password. A new password needs the current one.
#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateMeRequest {
    #[serde(default, deserialize_with = "super::serde_util::present")]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    display_name: Option<Option<String>>,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    current_password: Option<String>,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    new_password: Option<String>,
}

/// `GET /api/admin/me`.
pub(super) async fn me(
    who: Caller,
    State(st): State<Arc<AppState>>,
) -> Result<Json<Me>, AdminError> {
    let members = st.members();
    let has_members = members.platform_has_members().await.map_err(store_error)?;
    let identity = who.identity()?;
    let all = members.of_identity(identity).await.map_err(store_error)?;
    let platform = all.iter().find(|m| m.platform);
    let person = members.identity(identity).await.map_err(store_error)?;
    let member = Member {
        id: platform.map_or(0, |m| m.id),
        username: person.username,
        display_name: person.display_name,
        role: platform.map_or("member", |m| m.role.as_str()),
        enabled: person.enabled,
        created_at: person.created_at,
        last_login_at: person.last_login_at,
    };
    let counts = members.member_counts(identity).await.map_err(store_error)?;
    let view = |m: &MemberRecord| MeMembership {
        account_id: m.account_id,
        account_name: m.account_name.clone(),
        kind: m.kind.as_str(),
        role: m.role.as_str(),
        enabled: m.enabled,
        members: counts.get(&m.account_id).copied().unwrap_or(1),
    };
    let current = match &who {
        Caller::Customer(c) => all.iter().find(|m| m.id == c.id).map(view),
        _ => None,
    };
    Ok(Json(Me {
        member: Some(member),
        platform_role: platform.map(|m| m.role.as_str()),
        accounts: all.iter().filter(|m| !m.platform).map(view).collect(),
        current,
        has_members,
        can_create_accounts: platform.is_none() && st.signup_open(),
        can_create_teams: platform.is_none() && st.customers_create_teams(),
        orgs: if platform.is_none() {
            super::orgs::my_orgs(&st, identity).await?
        } else {
            Vec::new()
        },
    }))
}

/// `GET /api/admin/me/account`: the account the caller pays from. A
/// platform admin's own account; for a customer, the account this
/// request acts in. Anyone signed in may read their own, whatever their
/// role lets them see of other accounts.
pub(super) async fn my_account(
    who: Caller,
    State(st): State<Arc<AppState>>,
) -> Result<Json<MyAccount>, AdminError> {
    let id = match &who {
        Caller::Platform(_) => st
            .members()
            .admin_account(who.identity()?)
            .await
            .map_err(store_error)?,
        Caller::Customer(c) => c.account,
        Caller::Person(_) => {
            return Err(AdminError::NotFound("you are in no account yet".into()));
        }
    };
    let a = st.accounts().user(id).await.map_err(store_error)?;
    let (now, tz) = (fastllm_core::clock::unix_secs(), st.time_zone());
    let period = a.quota.period;
    Ok(Json(MyAccount {
        id: a.id,
        kind: a.kind.as_str(),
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
    }))
}

/// `PATCH /api/admin/me`: one's own display name or password, the same in
/// every account.
pub(super) async fn update_me(
    who: Caller,
    State(st): State<Arc<AppState>>,
    body: Result<Json<UpdateMeRequest>, JsonRejection>,
) -> Result<StatusCode, AdminError> {
    let Json(body) = body.map_err(|e| AdminError::BadRequest(e.body_text()))?;
    let identity = who.identity()?;
    let members = st.members();
    let hashed = match (&body.current_password, &body.new_password) {
        (_, None) => None,
        (current, Some(new)) => {
            let me = members.identity(identity).await.map_err(store_error)?;
            let stored = members
                .for_login(&me.username)
                .await
                .map_err(store_error)?
                .map(|(_, h)| h);
            let current = current.as_deref().unwrap_or("");
            if !fastllm_core::password::verify_or_dummy(current, stored.as_deref()) {
                return Err(AdminError::Forbidden(
                    "the current password is wrong".into(),
                ));
            }
            Some(hash(new)?)
        }
    };
    if body.display_name.is_none() && hashed.is_none() {
        return Err(AdminError::BadRequest("nothing to update".into()));
    }
    // A new password signs out every other device; this one stays.
    let ended = members
        .update_identity(
            identity,
            body.display_name.as_ref().map(Option::as_deref),
            None,
            hashed.as_deref(),
            who.audit_as().login.as_deref(),
        )
        .await
        .map_err(store_error)?;
    st.end_logins(&ended);
    if hashed.is_some() {
        audit(
            &st,
            who.audit_as(),
            "member.password",
            "member",
            None,
            None,
            None,
        )
        .await;
    }
    Ok(StatusCode::NO_CONTENT)
}

/// `POST /api/admin/me/accounts`: a personal or team account owned by the
/// signed-in customer. Only where signing up is open; otherwise the
/// platform creates accounts.
pub(super) async fn create_my_account(
    who: Caller,
    State(st): State<Arc<AppState>>,
    body: Result<Json<CreateAccountRequest>, JsonRejection>,
) -> Result<Response, AdminError> {
    let Json(body) = body.map_err(|e| AdminError::BadRequest(e.body_text()))?;
    let identity = who.identity()?;
    if matches!(who, Caller::Platform(_)) {
        return Err(AdminError::Forbidden(
            "a platform login cannot own a customer account".into(),
        ));
    }
    if !st.signup_open() {
        return Err(AdminError::Forbidden(
            "only the platform creates accounts on this gateway".into(),
        ));
    }
    let kind = AccountKind::from_name(&body.kind).ok_or_else(|| {
        AdminError::BadRequest(format!(
            "kind must be personal or team, not `{}`",
            body.kind
        ))
    })?;
    if kind == AccountKind::Team && !st.customers_create_teams() {
        return Err(AdminError::Forbidden(
            "only the platform creates team accounts on this gateway".into(),
        ));
    }
    let m = st
        .members()
        .create_owned_account(identity, &body.name, kind)
        .await
        .map_err(store_error)?;
    st.reload_billing().await.map_err(AdminError::internal)?;
    audit(
        &st,
        who.audit_as(),
        "user.create",
        "user",
        Some(m.account_id),
        None,
        Some(serde_json::json!({ "name": m.account_name, "kind": m.kind.as_str() })),
    )
    .await;
    let view = MeMembership {
        account_id: m.account_id,
        account_name: m.account_name,
        kind: m.kind.as_str(),
        role: m.role.as_str(),
        enabled: m.enabled,
        members: 1,
    };
    Ok((StatusCode::CREATED, Json(view)).into_response())
}
