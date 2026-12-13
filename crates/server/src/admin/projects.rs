//! Projects: the platform's view under
//! `/projects` (every project; guarded as accounts), and the portal's
//! under `/portal/projects` (those of the organizations one runs, which
//! one manages, and those given to one's teams, which one sees).
//!
//! Who may see or manage a project in the portal is decided in one place,
//! [`portal_access`]; every `/portal/projects/{id}` handler calls it first.

use std::sync::Arc;

use axum::Json;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, RawQuery, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use fastllm_core::access::{AccountKind, PortalAction, account_allows};
use fastllm_store::{ModelLimit, ProjectRecord, ProjectUpdate, UsageSubject};
use serde::{Deserialize, Serialize};

use super::error::store_error;
use super::users::PeriodQuota;
use super::{Admin, AdminError, Caller, Customer, audit};
use crate::state::AppState;

/// A project, as listed and shown.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct Project {
    id: i64,
    /// Short public id (`prj_` and ten hex digits), used in the console's
    /// links.
    sid: String,
    org_id: i64,
    /// The organization's short public id.
    org_sid: String,
    org_name: String,
    name: String,
    description: Option<String>,
    /// `key: value` pairs, by key.
    metadata: Vec<MetadataEntry>,
    enabled: bool,
    /// micro-USD the project's API keys may spend in total; `null`: none.
    quota: Option<i64>,
    /// micro-USD spent so far, recent requests included.
    spent: Option<i64>,
    /// `day`, `week` or `month`; `null`: no period budget.
    period: Option<&'static str>,
    /// micro-USD per period.
    period_quota: Option<i64>,
    /// Spent in the current period.
    period_spent: Option<i64>,
    /// Unix seconds when the current period ends.
    period_ends_at: Option<i64>,
    rpm_limit: Option<u32>,
    tpm_limit: Option<u64>,
    /// Models its API keys may use; empty: any.
    models: Vec<String>,
    model_limits: Vec<ModelLimitView>,
    /// The teams it is given to.
    teams: Vec<ProjectTeam>,
    api_keys: Option<i64>,
    created_at: i64,
    /// Whether the caller may change it.
    can_manage: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct MetadataEntry {
    key: String,
    value: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct ModelLimitView {
    model: String,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    rpm_limit: Option<u32>,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    tpm_limit: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct ProjectTeam {
    id: i64,
    /// The team account's short public id.
    sid: String,
    name: String,
}

/// Body of `POST /api/admin/projects` and the portal's: a new project in
/// an organization. Budget, models, limits and teams are set afterwards.
#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateProjectRequest {
    org_id: i64,
    name: String,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    description: Option<String>,
    /// micro-USD its API keys may spend in total.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    quota: Option<i64>,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    period_quota: Option<PeriodQuota>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CreateTeamProjectRequest {
    org_name: Option<String>,
    name: String,
    description: Option<String>,
    quota: Option<i64>,
}

/// Body of `PATCH /api/admin/projects/{id}` and the portal's. Omitted
/// fields are unchanged; `null` clears.
#[derive(Debug, Default, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateProjectRequest {
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional))]
    name: Option<String>,
    #[serde(default, deserialize_with = "super::serde_util::present")]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    description: Option<Option<String>>,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional))]
    metadata: Option<Vec<MetadataEntry>>,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional))]
    enabled: Option<bool>,
    #[serde(default, deserialize_with = "super::serde_util::present")]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    quota: Option<Option<i64>>,
    #[serde(default, deserialize_with = "super::serde_util::present")]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    period_quota: Option<Option<PeriodQuota>>,
    #[serde(default, deserialize_with = "super::serde_util::present")]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    rpm_limit: Option<Option<u32>>,
    #[serde(default, deserialize_with = "super::serde_util::present")]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    tpm_limit: Option<Option<u64>>,
    /// Replaces the list; empty: any model.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional))]
    models: Option<Vec<String>>,
    /// Replaces the list.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional))]
    model_limits: Option<Vec<ModelLimitView>>,
}

impl UpdateProjectRequest {
    fn to_store(&self) -> Result<ProjectUpdate, AdminError> {
        if self.rpm_limit == Some(Some(0)) || self.tpm_limit == Some(Some(0)) {
            return Err(AdminError::BadRequest(
                "a per-minute limit must be at least 1; leave it empty for none".into(),
            ));
        }
        Ok(ProjectUpdate {
            name: self.name.clone(),
            description: self.description.clone(),
            metadata: self
                .metadata
                .as_ref()
                .map(|m| m.iter().map(|e| (e.key.clone(), e.value.clone())).collect()),
            enabled: self.enabled,
            quota: self.quota,
            period: self.period_quota.map(|p| p.map(PeriodQuota::to_store)),
            rpm_limit: self.rpm_limit,
            tpm_limit: self.tpm_limit,
            models: self.models.clone(),
            model_limits: self.model_limits.as_ref().map(|l| {
                l.iter()
                    .map(|m| ModelLimit {
                        model: m.model.clone(),
                        rpm_limit: m.rpm_limit,
                        tpm_limit: m.tpm_limit,
                    })
                    .collect()
            }),
        })
    }
}

/// Builds the view of `p`, its spend including what is not settled yet.
async fn view(st: &AppState, p: ProjectRecord, can_manage: bool) -> Result<Project, AdminError> {
    let now = fastllm_core::clock::unix_secs();
    let tz = st.time_zone();
    let unsettled = st.ledger.project_unsettled(p.id);
    let period = p.quota.period;
    let names = st.accounts().users().await.map_err(store_error)?;
    let teams = p
        .teams
        .iter()
        .map(|id| {
            let u = names.iter().find(|u| u.id == *id);
            ProjectTeam {
                id: *id,
                sid: u.map(|u| u.sid.clone()).unwrap_or_default(),
                name: u.map_or_else(|| format!("#{id}"), |u| u.name.clone()),
            }
        })
        .collect();
    Ok(Project {
        id: p.id,
        sid: p.sid,
        org_id: p.org_id,
        org_sid: p.org_sid,
        org_name: p.org_name,
        name: p.name,
        description: p.description,
        metadata: p
            .metadata
            .into_iter()
            .map(|(key, value)| MetadataEntry { key, value })
            .collect(),
        enabled: p.enabled,
        quota: p.quota.total,
        spent: can_manage.then(|| p.quota.spent + unsettled),
        period: period.map(|(x, _)| x.as_str()),
        period_quota: period.map(|(_, q)| q),
        period_spent: can_manage.then(|| p.quota.spent_this_period(now, tz) + unsettled),
        period_ends_at: period.map(|(x, _)| x.end(now, tz)),
        rpm_limit: p.rpm_limit,
        tpm_limit: p.tpm_limit,
        models: p.models,
        model_limits: p
            .model_limits
            .into_iter()
            .map(|m| ModelLimitView {
                model: m.model,
                rpm_limit: m.rpm_limit,
                tpm_limit: m.tpm_limit,
            })
            .collect(),
        teams,
        api_keys: can_manage.then_some(p.api_keys),
        created_at: p.created_at,
        can_manage,
    })
}

/// What the store says of a project, for the audit log.
fn audit_of(p: &Project) -> Option<serde_json::Value> {
    Some(serde_json::json!({
        "name": p.name,
        "description": p.description,
        "enabled": p.enabled,
        "quota": p.quota,
        "period": p.period,
        "period_quota": p.period_quota,
        "rpm_limit": p.rpm_limit,
        "tpm_limit": p.tpm_limit,
        "models": p.models,
        "teams": p.teams.iter().map(|t| &t.name).collect::<Vec<_>>(),
    }))
}

async fn after_change(st: &AppState) -> Result<(), AdminError> {
    // Budgets and limits apply to the next request.
    st.settle_billing().await.map_err(AdminError::internal)?;
    st.reload_api_keys().await.map_err(AdminError::internal)?;
    Ok(())
}

// ---------------------------------------------------------------------------
// The platform's: every project
// ---------------------------------------------------------------------------

/// `GET /api/admin/projects`.
pub(super) async fn list(
    _: Admin,
    State(st): State<Arc<AppState>>,
) -> Result<Json<Vec<Project>>, AdminError> {
    let mut out = Vec::new();
    for p in st.projects().list(None).await.map_err(store_error)? {
        out.push(view(&st, p, true).await?);
    }
    Ok(Json(out))
}

/// `GET /api/admin/projects/{id}`.
pub(super) async fn get(
    _: Admin,
    State(st): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> Result<Json<Project>, AdminError> {
    let p = st.projects().get(id).await.map_err(store_error)?;
    Ok(Json(view(&st, p, true).await?))
}

/// `POST /api/admin/projects`.
pub(super) async fn create(
    who: Admin,
    State(st): State<Arc<AppState>>,
    body: Result<Json<CreateProjectRequest>, JsonRejection>,
) -> Result<Response, AdminError> {
    let Json(body) = body.map_err(|e| AdminError::BadRequest(e.body_text()))?;
    create_in(&st, &who, body).await
}

/// `PATCH /api/admin/projects/{id}`.
pub(super) async fn update(
    who: Admin,
    State(st): State<Arc<AppState>>,
    Path(id): Path<i64>,
    body: Result<Json<UpdateProjectRequest>, JsonRejection>,
) -> Result<Json<Project>, AdminError> {
    let Json(body) = body.map_err(|e| AdminError::BadRequest(e.body_text()))?;
    Ok(Json(update_one(&st, &who, id, &body).await?))
}

/// `DELETE /api/admin/projects/{id}`.
pub(super) async fn delete(
    who: Admin,
    State(st): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> Result<StatusCode, AdminError> {
    delete_one(&st, &who, id).await
}

/// `PUT /api/admin/projects/{id}/teams/{team}`.
pub(super) async fn add_team(
    who: Admin,
    State(st): State<Arc<AppState>>,
    Path((id, team)): Path<(i64, i64)>,
) -> Result<StatusCode, AdminError> {
    set_team(&st, &who, id, team, true).await
}

/// `DELETE /api/admin/projects/{id}/teams/{team}`.
pub(super) async fn remove_team(
    who: Admin,
    State(st): State<Arc<AppState>>,
    Path((id, team)): Path<(i64, i64)>,
) -> Result<StatusCode, AdminError> {
    set_team(&st, &who, id, team, false).await
}

/// `GET /api/admin/projects/{id}/usage?hours=`.
pub(super) async fn usage(
    _: Admin,
    State(st): State<Arc<AppState>>,
    Path(id): Path<i64>,
    RawQuery(q): RawQuery,
) -> Result<Json<super::logs::UsageReportView>, AdminError> {
    st.projects().get(id).await.map_err(store_error)?;
    super::logs::subject_report(&st, UsageSubject::Project(id), q.as_deref()).await
}

/// `GET /api/admin/projects/{id}/api-keys`.
pub(super) async fn api_keys(
    _: Admin,
    State(st): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> Result<Json<Vec<super::api_keys::ApiKey>>, AdminError> {
    st.projects().get(id).await.map_err(store_error)?;
    Ok(Json(keys_of(&st, id).await?))
}

async fn keys_of(st: &AppState, project: i64) -> Result<Vec<super::api_keys::ApiKey>, AdminError> {
    super::api_keys::views(st, |k| k.project_id == Some(project)).await
}

async fn create_in(
    st: &AppState,
    who: &Admin,
    body: CreateProjectRequest,
) -> Result<Response, AdminError> {
    if body.quota.is_some_and(|q| q < 0) {
        return Err(AdminError::BadRequest("a budget cannot be negative".into()));
    }
    let settings = ProjectUpdate {
        description: Some(body.description.clone()),
        quota: Some(body.quota),
        period: Some(body.period_quota.map(PeriodQuota::to_store)),
        ..ProjectUpdate::default()
    };
    let p = st
        .projects()
        .create(body.org_id, &body.name, &settings)
        .await
        .map_err(store_error)?;
    created(st, who, p).await
}

async fn created(st: &AppState, who: &Admin, p: ProjectRecord) -> Result<Response, AdminError> {
    after_change(st).await?;
    let v = view(st, p, true).await?;
    audit(
        st,
        who,
        "project.create",
        "project",
        Some(v.id),
        None,
        audit_of(&v),
    )
    .await;
    Ok((StatusCode::CREATED, Json(v)).into_response())
}

async fn update_one(
    st: &AppState,
    who: &Admin,
    id: i64,
    body: &UpdateProjectRequest,
) -> Result<Project, AdminError> {
    let before = view(st, st.projects().get(id).await.map_err(store_error)?, true).await?;
    // Spend so far lands first: a budget changed now counts it.
    st.settle_billing().await.map_err(AdminError::internal)?;
    let p = st
        .projects()
        .update(id, &body.to_store()?)
        .await
        .map_err(store_error)?;
    after_change(st).await?;
    let after = view(st, p, true).await?;
    audit(
        st,
        who,
        "project.update",
        "project",
        Some(id),
        audit_of(&before),
        audit_of(&after),
    )
    .await;
    Ok(after)
}

async fn delete_one(st: &AppState, who: &Admin, id: i64) -> Result<StatusCode, AdminError> {
    let before = view(st, st.projects().get(id).await.map_err(store_error)?, true).await?;
    st.projects().delete(id).await.map_err(store_error)?;
    after_change(st).await?;
    audit(
        st,
        who,
        "project.delete",
        "project",
        Some(id),
        audit_of(&before),
        None,
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

async fn set_team(
    st: &AppState,
    who: &Admin,
    id: i64,
    team: i64,
    on: bool,
) -> Result<StatusCode, AdminError> {
    let before = view(st, st.projects().get(id).await.map_err(store_error)?, true).await?;
    if on {
        st.projects().add_team(id, team).await
    } else {
        st.projects().remove_team(id, team).await
    }
    .map_err(store_error)?;
    after_change(st).await?;
    let after = view(st, st.projects().get(id).await.map_err(store_error)?, true).await?;
    audit(
        st,
        who,
        "project.update",
        "project",
        Some(id),
        audit_of(&before),
        audit_of(&after),
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

// ---------------------------------------------------------------------------
// The portal's: one's organizations' projects, and one's teams'
// ---------------------------------------------------------------------------

/// What a signed-in customer may do with a project.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reach {
    /// They run its organization.
    Manage,
    /// It is given to a team they are in.
    See,
}

/// Whether the caller may see project `p`, and manage it. The one check
/// every `/portal/projects/{id}` handler makes. Platform callers use
/// `/projects`; anyone else not reaching it is told it does not exist.
async fn portal_access(
    st: &AppState,
    who: &Caller,
    p: &ProjectRecord,
) -> Result<Reach, AdminError> {
    if matches!(who, Caller::Platform(_)) {
        return Err(AdminError::Forbidden(
            "the platform manages projects under /projects".into(),
        ));
    }
    let identity = who.identity()?;
    if st
        .orgs()
        .is_admin(identity, p.org_id)
        .await
        .map_err(store_error)?
    {
        return Ok(Reach::Manage);
    }
    let mine = st
        .members()
        .of_identity(identity)
        .await
        .map_err(store_error)?;
    if mine
        .iter()
        .any(|m| m.enabled && p.teams.contains(&m.account_id))
    {
        return Ok(Reach::See);
    }
    Err(AdminError::NotFound(format!("project {} not found", p.id)))
}

async fn portal_project(
    st: &AppState,
    who: &Caller,
    id: i64,
    manage: bool,
) -> Result<(ProjectRecord, Reach), AdminError> {
    let missing = || AdminError::NotFound(format!("project {id} not found"));
    let p = st.projects().get(id).await.map_err(|_| missing())?;
    let reach = portal_access(st, who, &p).await?;
    if manage && reach != Reach::Manage {
        return Err(AdminError::Forbidden(
            "only the organization's admins change its projects".into(),
        ));
    }
    Ok((p, reach))
}

/// `GET /api/admin/portal/projects`: the projects of the organizations
/// the caller runs, and those given to their teams.
pub(super) async fn portal_list(
    who: Caller,
    State(st): State<Arc<AppState>>,
) -> Result<Json<Vec<Project>>, AdminError> {
    if matches!(who, Caller::Platform(_)) {
        return Ok(Json(Vec::new()));
    }
    let mut out = Vec::new();
    for p in st.projects().list(None).await.map_err(store_error)? {
        if let Ok(reach) = portal_access(&st, &who, &p).await {
            out.push(view(&st, p, reach == Reach::Manage).await?);
        }
    }
    Ok(Json(out))
}

/// `GET /api/admin/portal/projects/{id}`.
pub(super) async fn portal_get(
    who: Caller,
    State(st): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> Result<Json<Project>, AdminError> {
    let (p, reach) = portal_project(&st, &who, id, false).await?;
    Ok(Json(view(&st, p, reach == Reach::Manage).await?))
}

/// `POST /api/admin/portal/projects`: in an organization the caller runs.
pub(super) async fn portal_create(
    who: Caller,
    State(st): State<Arc<AppState>>,
    body: Result<Json<CreateProjectRequest>, JsonRejection>,
) -> Result<Response, AdminError> {
    let Json(body) = body.map_err(|e| AdminError::BadRequest(e.body_text()))?;
    if matches!(who, Caller::Platform(_))
        || !st
            .orgs()
            .is_admin(who.identity()?, body.org_id)
            .await
            .map_err(store_error)?
    {
        return Err(AdminError::NotFound(format!(
            "organization {} not found",
            body.org_id
        )));
    }
    let by = who.audit_as().clone();
    create_in(&st, &by, body).await
}

pub(super) async fn portal_create_team_project(
    me: Customer,
    State(st): State<Arc<AppState>>,
    body: Result<Json<CreateTeamProjectRequest>, JsonRejection>,
) -> Result<Response, AdminError> {
    me.require(PortalAction::ManageOwners)?;
    if me.kind != AccountKind::Team {
        return Err(AdminError::Forbidden(
            "only team owners can open a project".into(),
        ));
    }
    let Json(body) = body.map_err(|e| AdminError::BadRequest(e.body_text()))?;
    let settings = ProjectUpdate {
        description: Some(body.description),
        quota: Some(body.quota),
        ..ProjectUpdate::default()
    };
    let (project, opened_org) = st
        .projects()
        .create_for_team(
            me.account,
            me.identity,
            body.org_name.as_deref(),
            &body.name,
            &settings,
        )
        .await
        .map_err(store_error)?;
    if opened_org {
        audit(
            &st,
            &me.by,
            "org.create",
            "org",
            Some(project.org_id),
            None,
            Some(serde_json::json!({ "name": project.org_name, "team": me.account })),
        )
        .await;
        audit(
            &st,
            &me.by,
            "user.org",
            "user",
            Some(me.account),
            Some(serde_json::json!({ "org": null })),
            Some(serde_json::json!({ "org": project.org_id })),
        )
        .await;
    }
    created(&st, &me.by, project).await
}

/// `PATCH /api/admin/portal/projects/{id}`.
pub(super) async fn portal_update(
    who: Caller,
    State(st): State<Arc<AppState>>,
    Path(id): Path<i64>,
    body: Result<Json<UpdateProjectRequest>, JsonRejection>,
) -> Result<Json<Project>, AdminError> {
    portal_project(&st, &who, id, true).await?;
    let Json(body) = body.map_err(|e| AdminError::BadRequest(e.body_text()))?;
    Ok(Json(update_one(&st, who.audit_as(), id, &body).await?))
}

/// `DELETE /api/admin/portal/projects/{id}`.
pub(super) async fn portal_delete(
    who: Caller,
    State(st): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> Result<StatusCode, AdminError> {
    portal_project(&st, &who, id, true).await?;
    delete_one(&st, who.audit_as(), id).await
}

/// `PUT /api/admin/portal/projects/{id}/teams/{team}`.
pub(super) async fn portal_add_team(
    who: Caller,
    State(st): State<Arc<AppState>>,
    Path((id, team)): Path<(i64, i64)>,
) -> Result<StatusCode, AdminError> {
    portal_project(&st, &who, id, true).await?;
    set_team(&st, who.audit_as(), id, team, true).await
}

/// `DELETE /api/admin/portal/projects/{id}/teams/{team}`.
pub(super) async fn portal_remove_team(
    who: Caller,
    State(st): State<Arc<AppState>>,
    Path((id, team)): Path<(i64, i64)>,
) -> Result<StatusCode, AdminError> {
    portal_project(&st, &who, id, true).await?;
    set_team(&st, who.audit_as(), id, team, false).await
}

/// `GET /api/admin/portal/projects/{id}/usage?hours=`.
pub(super) async fn portal_usage(
    who: Caller,
    State(st): State<Arc<AppState>>,
    Path(id): Path<i64>,
    RawQuery(q): RawQuery,
) -> Result<Json<super::logs::UsageReportView>, AdminError> {
    let (_, reach) = portal_project(&st, &who, id, false).await?;
    if reach != Reach::Manage {
        return Err(AdminError::Forbidden(
            "project-wide usage is available to organization administrators".into(),
        ));
    }
    super::logs::subject_report(&st, UsageSubject::Project(id), q.as_deref()).await
}

/// `GET /api/admin/portal/projects/{id}/api-keys`: all of them for its
/// organization's admins; a team member sees their teams' only.
pub(super) async fn portal_api_keys(
    who: Caller,
    State(st): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> Result<Json<Vec<super::api_keys::ApiKey>>, AdminError> {
    let (p, reach) = portal_project(&st, &who, id, false).await?;
    if reach == Reach::Manage {
        return Ok(Json(keys_of(&st, id).await?));
    }
    let memberships = st
        .members()
        .of_identity(who.identity()?)
        .await
        .map_err(store_error)?;
    let keys = super::api_keys::views(&st, |k| {
        k.project_id == Some(id)
            && memberships.iter().any(|m| {
                m.enabled
                    && p.teams.contains(&m.account_id)
                    && k.user_id == Some(m.account_id)
                    && super::auth::account_role(m).is_some_and(|role| {
                        account_allows(role, m.kind, PortalAction::SeeAllApiKeys)
                            || k.member_id == Some(m.id)
                    })
            })
    })
    .await?;
    Ok(Json(keys))
}
