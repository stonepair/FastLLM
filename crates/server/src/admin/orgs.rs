//! Organizations: the platform's view
//! under `/orgs` (every organization; guarded as accounts), and an
//! organization admin's under `/portal/orgs` (only the ones they run).
//!
//! An organization admin's rights come from one place, [`run_org`]: it
//! finds the organization and refuses anyone who does not run it. Every
//! `/portal/orgs/{id}/...` handler calls it first; a team of theirs is
//! further checked to be in that organization by [`team_in`].

use std::sync::Arc;

use axum::Json;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, RawQuery, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use fastllm_store::{NewOwner, OrgRecord};
use serde::{Deserialize, Serialize};

use super::account_members::{
    AccountMember, CreateAccountMemberRequest, UpdateAccountMemberRequest, account_members,
    create_account_member, delete_account_member, update_account_member,
};
use super::error::store_error;
use super::users::NewAccountOwner;
use super::{Admin, AdminError, Caller, audit, snapshot};
use crate::state::AppState;

/// An organization, as listed.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct Org {
    id: i64,
    /// Short public id (`org_` and ten hex digits), used in the console's
    /// links.
    sid: String,
    name: String,
    remark: Option<String>,
    /// Team accounts in it.
    teams: i64,
    /// Logins that run it.
    admins: i64,
    self_service: bool,
    /// Unix seconds.
    created_at: i64,
}

impl From<OrgRecord> for Org {
    fn from(o: OrgRecord) -> Self {
        Self {
            id: o.id,
            sid: o.sid,
            name: o.name,
            remark: o.remark,
            teams: o.teams,
            admins: o.admins,
            self_service: o.self_service,
            created_at: o.created_at,
        }
    }
}

/// One of an organization's admins.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct OrgAdmin {
    /// The login's id.
    id: i64,
    username: String,
    display_name: Option<String>,
    /// When they became one, Unix seconds.
    since: i64,
    inherited: bool,
}

/// A team in an organization, as its admin sees it: enough to know it,
/// not its balance or settings, which are the platform's.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct OrgTeam {
    id: i64,
    /// The team account's short public id.
    sid: String,
    name: String,
    enabled: bool,
    members: u32,
    /// Most members it may have; `null`: no limit.
    member_limit: Option<u32>,
    /// Lifetime spend, micro-USD.
    spent: i64,
    /// Usernames of its owners.
    owners: Vec<String>,
    created_at: i64,
}

/// Body of `POST /api/admin/orgs`.
#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateOrgRequest {
    name: String,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    remark: Option<String>,
    /// Who runs it: an existing login, or a new one (with a password).
    admin: NewAccountOwner,
}

/// Body of `PATCH /api/admin/orgs/{id}`. Omitted fields are unchanged.
#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateOrgRequest {
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional))]
    name: Option<String>,
    /// `null` clears it.
    #[serde(default, deserialize_with = "super::serde_util::present")]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    remark: Option<Option<String>>,
}

/// Body of `POST /api/admin/orgs/{id}/admins` and the portal's: an
/// existing login, or a new one (with a password).
#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub(crate) struct AddOrgAdminRequest {
    admin: NewAccountOwner,
}

/// Body of `POST /api/admin/portal/orgs/{id}/teams`: a new team in the
/// organization and its owner. (The platform puts a team in an
/// organization from the team's side: `org_id` on the account.)
#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateOrgTeamRequest {
    name: String,
    owner: NewAccountOwner,
}

/// The store's form of a new or existing login named in a request; the
/// password, if any, hashed into `hashed`.
fn new_owner<'a>(
    who: &'a NewAccountOwner,
    hashed: &'a Option<String>,
    existing: Option<i64>,
) -> NewOwner<'a> {
    match (hashed, existing) {
        (Some(h), _) => NewOwner::New {
            username: who.username(),
            display_name: who.display_name(),
            password_hash: h,
        },
        (None, Some(id)) => NewOwner::Existing(id),
        (None, None) => NewOwner::Existing(0),
    }
}

/// Hashes a new login's password, or finds an existing login by name.
async fn resolve(
    st: &AppState,
    who: &NewAccountOwner,
) -> Result<(Option<String>, Option<i64>), AdminError> {
    if let Some(p) = who.password() {
        return Ok((Some(super::members::hash(p)?), None));
    }
    let id = st
        .members()
        .identity_by_name(who.username())
        .await
        .map_err(store_error)?
        .ok_or_else(|| {
            AdminError::BadRequest(format!(
                "no login named `{}`; give a password to create one",
                who.username().trim()
            ))
        })?
        .id;
    Ok((None, Some(id)))
}

async fn admins_of(st: &AppState, org: i64) -> Result<Vec<OrgAdmin>, AdminError> {
    Ok(st
        .orgs()
        .admins(org)
        .await
        .map_err(store_error)?
        .into_iter()
        .map(|a| OrgAdmin {
            id: a.identity_id,
            username: a.username,
            display_name: a.display_name,
            since: a.created_at,
            inherited: a.inherited,
        })
        .collect())
}

async fn teams_of(st: &AppState, org: i64) -> Result<Vec<OrgTeam>, AdminError> {
    let ids = st.orgs().teams(org).await.map_err(store_error)?;
    let members = st.members().list(None).await.map_err(store_error)?;
    let mut out = Vec::new();
    for id in ids {
        let u = st.accounts().user(id).await.map_err(store_error)?;
        let mine: Vec<_> = members.iter().filter(|m| m.account_id == id).collect();
        out.push(OrgTeam {
            id,
            sid: u.sid,
            name: u.name,
            enabled: u.enabled,
            members: u32::try_from(mine.len()).unwrap_or(u32::MAX),
            member_limit: u.member_limit,
            spent: u.spent,
            owners: mine
                .iter()
                .filter(|m| m.role == fastllm_store::MemberRole::Owner)
                .map(|m| m.username.clone())
                .collect(),
            created_at: u.created_at,
        });
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// The platform's: every organization
// ---------------------------------------------------------------------------

/// `GET /api/admin/orgs`.
pub(super) async fn list(
    _: Admin,
    State(st): State<Arc<AppState>>,
) -> Result<Json<Vec<Org>>, AdminError> {
    Ok(Json(
        st.orgs()
            .list()
            .await
            .map_err(store_error)?
            .into_iter()
            .map(Org::from)
            .collect(),
    ))
}

/// `GET /api/admin/orgs/{id}`.
pub(super) async fn get(
    _: Admin,
    State(st): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> Result<Json<Org>, AdminError> {
    Ok(Json(st.orgs().get(id).await.map_err(store_error)?.into()))
}

/// `POST /api/admin/orgs`: a new organization and who runs it.
pub(super) async fn create(
    who: Admin,
    State(st): State<Arc<AppState>>,
    body: Result<Json<CreateOrgRequest>, JsonRejection>,
) -> Result<Response, AdminError> {
    let Json(body) = body.map_err(|e| AdminError::BadRequest(e.body_text()))?;
    let (hashed, existing) = resolve(&st, &body.admin).await?;
    let o = st
        .orgs()
        .create(
            &body.name,
            body.remark.as_deref(),
            new_owner(&body.admin, &hashed, existing),
        )
        .await
        .map_err(store_error)?;
    super::reload_billing(&st).await?;
    let view = Org::from(o);
    audit(
        &st,
        &who,
        "org.create",
        "org",
        Some(view.id),
        None,
        Some(serde_json::json!({
            "name": view.name, "remark": view.remark,
            "admin": body.admin.username().trim(),
        })),
    )
    .await;
    Ok((StatusCode::CREATED, Json(view)).into_response())
}

/// `PATCH /api/admin/orgs/{id}`.
pub(super) async fn update(
    who: Admin,
    State(st): State<Arc<AppState>>,
    Path(id): Path<i64>,
    body: Result<Json<UpdateOrgRequest>, JsonRejection>,
) -> Result<Json<Org>, AdminError> {
    let Json(body) = body.map_err(|e| AdminError::BadRequest(e.body_text()))?;
    let before = Org::from(st.orgs().get(id).await.map_err(store_error)?);
    let after = Org::from(
        st.orgs()
            .update(
                id,
                body.name.as_deref(),
                body.remark.as_ref().map(Option::as_deref),
            )
            .await
            .map_err(store_error)?,
    );
    let fields = |o: &Org| serde_json::json!({ "name": o.name, "remark": o.remark });
    audit(
        &st,
        &who,
        "org.update",
        "org",
        Some(id),
        Some(fields(&before)),
        Some(fields(&after)),
    )
    .await;
    Ok(Json(after))
}

/// `DELETE /api/admin/orgs/{id}`: its teams leave it and stay.
pub(super) async fn delete(
    who: Admin,
    State(st): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> Result<StatusCode, AdminError> {
    let before = Org::from(st.orgs().get(id).await.map_err(store_error)?);
    st.orgs().delete(id).await.map_err(store_error)?;
    super::reload_billing(&st).await?;
    audit(
        &st,
        &who,
        "org.delete",
        "org",
        Some(id),
        snapshot(&before),
        None,
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

/// `GET /api/admin/orgs/{id}/teams`.
pub(super) async fn teams(
    _: Admin,
    State(st): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> Result<Json<Vec<OrgTeam>>, AdminError> {
    st.orgs().get(id).await.map_err(store_error)?;
    Ok(Json(teams_of(&st, id).await?))
}

/// `DELETE /api/admin/orgs/{id}/teams/{team}`: takes a team out of it.
pub(super) async fn remove_team(
    who: Admin,
    State(st): State<Arc<AppState>>,
    Path((id, team)): Path<(i64, i64)>,
) -> Result<StatusCode, AdminError> {
    st.orgs().remove_team(id, team).await.map_err(store_error)?;
    st.reload_api_keys().await.map_err(AdminError::internal)?;
    audit(
        &st,
        &who,
        "user.org",
        "user",
        Some(team),
        Some(serde_json::json!({ "org": id })),
        Some(serde_json::json!({ "org": null })),
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn spend(
    _: Admin,
    State(st): State<Arc<AppState>>,
    Path(id): Path<i64>,
    RawQuery(q): RawQuery,
) -> Result<Response, AdminError> {
    st.orgs().get(id).await.map_err(store_error)?;
    super::reports::organization_spend(&st, id, q.as_deref()).await
}

pub(super) async fn portal_spend(
    who: Caller,
    State(st): State<Arc<AppState>>,
    Path(id): Path<i64>,
    RawQuery(q): RawQuery,
) -> Result<Response, AdminError> {
    run_org(&st, &who, id).await?;
    super::reports::organization_spend(&st, id, q.as_deref()).await
}

/// `GET /api/admin/orgs/{id}/admins`.
pub(super) async fn admins(
    _: Admin,
    State(st): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> Result<Json<Vec<OrgAdmin>>, AdminError> {
    st.orgs().get(id).await.map_err(store_error)?;
    Ok(Json(admins_of(&st, id).await?))
}

/// `POST /api/admin/orgs/{id}/admins`.
pub(super) async fn add_admin(
    who: Admin,
    State(st): State<Arc<AppState>>,
    Path(id): Path<i64>,
    body: Result<Json<AddOrgAdminRequest>, JsonRejection>,
) -> Result<Response, AdminError> {
    let Json(body) = body.map_err(|e| AdminError::BadRequest(e.body_text()))?;
    add_admin_to(&st, &who, id, &body.admin).await
}

/// `DELETE /api/admin/orgs/{id}/admins/{login}`.
pub(super) async fn remove_admin(
    who: Admin,
    State(st): State<Arc<AppState>>,
    Path((id, login)): Path<(i64, i64)>,
) -> Result<StatusCode, AdminError> {
    remove_admin_from(&st, &who, id, login).await
}

async fn add_admin_to(
    st: &AppState,
    who: &Admin,
    org: i64,
    admin: &NewAccountOwner,
) -> Result<Response, AdminError> {
    let (hashed, existing) = resolve(st, admin).await?;
    let identity = st
        .orgs()
        .add_admin(org, new_owner(admin, &hashed, existing))
        .await
        .map_err(store_error)?;
    super::reload_billing(st).await?;
    audit(
        st,
        who,
        "org.admin_add",
        "org",
        Some(org),
        None,
        Some(serde_json::json!({ "admin": admin.username().trim(), "new": hashed.is_some() })),
    )
    .await;
    let view = admins_of(st, org)
        .await?
        .into_iter()
        .find(|a| a.id == identity)
        .ok_or_else(|| AdminError::internal("admin just added is missing"))?;
    Ok((StatusCode::CREATED, Json(view)).into_response())
}

async fn remove_admin_from(
    st: &AppState,
    who: &Admin,
    org: i64,
    login: i64,
) -> Result<StatusCode, AdminError> {
    let name = admins_of(st, org)
        .await?
        .into_iter()
        .find(|a| a.id == login)
        .map(|a| a.username);
    st.orgs()
        .remove_admin(org, login)
        .await
        .map_err(store_error)?;
    audit(
        st,
        who,
        "org.admin_remove",
        "org",
        Some(org),
        Some(serde_json::json!({ "admin": name })),
        None,
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

// ---------------------------------------------------------------------------
// An organization admin's: the ones they run
// ---------------------------------------------------------------------------

/// A signed-in customer who runs organization `org`; for the audit log,
/// who they are. Refuses everyone else, platform callers included (they
/// use `/orgs`). The one check every `/portal/orgs/{id}` handler makes.
async fn run_org(st: &AppState, who: &Caller, org: i64) -> Result<Admin, AdminError> {
    if matches!(who, Caller::Platform(_)) {
        return Err(AdminError::Forbidden(
            "the platform manages organizations under /orgs".into(),
        ));
    }
    let identity = who.identity()?;
    if !st
        .orgs()
        .is_admin(identity, org)
        .await
        .map_err(store_error)?
    {
        // Not saying whether it exists: only its admins learn that.
        return Err(AdminError::NotFound(format!(
            "organization {org} not found"
        )));
    }
    Ok(who.audit_as().clone())
}

/// Refuses team `team` unless it is in organization `org`.
async fn team_in(st: &AppState, org: i64, team: i64) -> Result<(), AdminError> {
    if st.orgs().of_account(team).await.map_err(store_error)? == Some(org) {
        Ok(())
    } else {
        Err(AdminError::NotFound(format!(
            "account {team} is not in organization {org}"
        )))
    }
}

/// `GET /api/admin/portal/orgs`: the organizations the caller runs.
pub(super) async fn portal_list(
    who: Caller,
    State(st): State<Arc<AppState>>,
) -> Result<Json<Vec<Org>>, AdminError> {
    if matches!(who, Caller::Platform(_)) {
        return Ok(Json(Vec::new()));
    }
    Ok(Json(
        st.orgs()
            .run_by(who.identity()?)
            .await
            .map_err(store_error)?
            .into_iter()
            .map(Org::from)
            .collect(),
    ))
}

/// `GET /api/admin/portal/orgs/{id}/teams`.
pub(super) async fn portal_teams(
    who: Caller,
    State(st): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> Result<Json<Vec<OrgTeam>>, AdminError> {
    run_org(&st, &who, id).await?;
    Ok(Json(teams_of(&st, id).await?))
}

/// `POST /api/admin/portal/orgs/{id}/teams`: a new team in the
/// organization, and its owner (an existing login or a new one).
pub(super) async fn portal_create_team(
    who: Caller,
    State(st): State<Arc<AppState>>,
    Path(id): Path<i64>,
    body: Result<Json<CreateOrgTeamRequest>, JsonRejection>,
) -> Result<Response, AdminError> {
    let by = run_org(&st, &who, id).await?;
    if st.orgs().get(id).await.map_err(store_error)?.self_service && !st.customers_create_teams() {
        return Err(AdminError::Forbidden(
            "self-service team creation is disabled".into(),
        ));
    }
    let Json(body) = body.map_err(|e| AdminError::BadRequest(e.body_text()))?;
    let (hashed, existing) = resolve(&st, &body.owner).await?;
    let team = st
        .orgs()
        .create_team(id, &body.name, new_owner(&body.owner, &hashed, existing))
        .await
        .map_err(store_error)?;
    super::reload_billing(&st).await?;
    audit(
        &st,
        &by,
        "user.create",
        "user",
        Some(team),
        None,
        Some(serde_json::json!({
            "name": body.name.trim(), "kind": "team", "org": id,
            "owner": body.owner.username().trim(),
        })),
    )
    .await;
    let view = teams_of(&st, id)
        .await?
        .into_iter()
        .find(|t| t.id == team)
        .ok_or_else(|| AdminError::internal("team just made is missing"))?;
    Ok((StatusCode::CREATED, Json(view)).into_response())
}

/// `GET /api/admin/portal/orgs/{id}/admins`.
pub(super) async fn portal_admins(
    who: Caller,
    State(st): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> Result<Json<Vec<OrgAdmin>>, AdminError> {
    run_org(&st, &who, id).await?;
    Ok(Json(admins_of(&st, id).await?))
}

/// `GET /api/admin/portal/orgs/{id}/teams/{team}/members`.
pub(super) async fn portal_members(
    who: Caller,
    State(st): State<Arc<AppState>>,
    Path((id, team)): Path<(i64, i64)>,
) -> Result<Json<Vec<AccountMember>>, AdminError> {
    run_org(&st, &who, id).await?;
    team_in(&st, id, team).await?;
    Ok(Json(account_members(&st, team).await?))
}

/// `POST /api/admin/portal/orgs/{id}/teams/{team}/members`: as a team's
/// owner may, owners included.
pub(super) async fn portal_add_member(
    who: Caller,
    State(st): State<Arc<AppState>>,
    Path((id, team)): Path<(i64, i64)>,
    body: Result<Json<CreateAccountMemberRequest>, JsonRejection>,
) -> Result<Response, AdminError> {
    let by = run_org(&st, &who, id).await?;
    team_in(&st, id, team).await?;
    let Json(body) = body.map_err(|e| AdminError::BadRequest(e.body_text()))?;
    if !body.makes_login() {
        return Err(AdminError::BadRequest(
            "give a password: a new login is made for them; someone who already has one joins by invitation"
                .into(),
        ));
    }
    let view = create_account_member(&st, &by, team, body).await?;
    Ok((StatusCode::CREATED, Json(view)).into_response())
}

/// `PATCH /api/admin/portal/orgs/{id}/teams/{team}/members/{member}`.
pub(super) async fn portal_update_member(
    who: Caller,
    State(st): State<Arc<AppState>>,
    Path((id, team, member)): Path<(i64, i64, i64)>,
    body: Result<Json<UpdateAccountMemberRequest>, JsonRejection>,
) -> Result<Json<AccountMember>, AdminError> {
    let by = run_org(&st, &who, id).await?;
    team_in(&st, id, team).await?;
    let Json(body) = body.map_err(|e| AdminError::BadRequest(e.body_text()))?;
    Ok(Json(
        update_account_member(&st, &by, team, member, body).await?,
    ))
}

/// `DELETE /api/admin/portal/orgs/{id}/teams/{team}/members/{member}`.
pub(super) async fn portal_delete_member(
    who: Caller,
    State(st): State<Arc<AppState>>,
    Path((id, team, member)): Path<(i64, i64, i64)>,
) -> Result<StatusCode, AdminError> {
    let by = run_org(&st, &who, id).await?;
    team_in(&st, id, team).await?;
    delete_account_member(&st, &by, team, member).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `GET /api/admin/portal/orgs/{id}/logins/suggest`: a free username and
/// a fresh password, for a team owner or member its admin makes.
pub(super) async fn portal_suggest_login(
    who: Caller,
    State(st): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> Result<Response, AdminError> {
    run_org(&st, &who, id).await?;
    let mut res = Json(super::portal::SuggestedMemberLogin::fresh(&st).await?).into_response();
    // A password: never cached.
    res.headers_mut().insert(
        axum::http::header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-store"),
    );
    Ok(res)
}

/// `GET /api/admin/portal/orgs/{id}/logins/check?username=`.
pub(super) async fn portal_check_login(
    who: Caller,
    st: State<Arc<AppState>>,
    Path(id): Path<i64>,
    q: axum::extract::RawQuery,
) -> Result<Json<super::users::LoginCheck>, AdminError> {
    run_org(&st, &who, id).await?;
    super::users::login_check(&st, q).await
}

/// The organizations a person is in, for their profile: the ones they
/// run, and those of the teams they are in.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct MyOrg {
    id: i64,
    name: String,
    /// Whether they run it.
    admin: bool,
}

/// The organizations `identity` runs or is in through a team, by name.
pub(super) async fn my_orgs(st: &AppState, identity: i64) -> Result<Vec<MyOrg>, AdminError> {
    let run = st.orgs().run_by(identity).await.map_err(store_error)?;
    let mut out: Vec<MyOrg> = run
        .iter()
        .map(|o| MyOrg {
            id: o.id,
            name: o.name.clone(),
            admin: true,
        })
        .collect();
    for o in st.orgs().of_identity(identity).await.map_err(store_error)? {
        if !out.iter().any(|m| m.id == o.id) {
            out.push(MyOrg {
                id: o.id,
                name: o.name,
                admin: false,
            });
        }
    }
    out.sort_by_key(|o| o.name.to_lowercase());
    Ok(out)
}
