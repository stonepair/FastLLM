//! `/api/admin/groups`: upstream groups that scope API keys.
//!
//! Every change reloads routing before responding, so an API key loses or
//! gains upstreams from the next request on.
//!
//! A group owns the order of its upstreams: each member has a priority
//! (higher first; equal ones form a level) and a weight (its share of
//! the level), so the same upstream can lead one group and back up
//! another. That order is the default for every model; a model may have
//! its own instead (`model_orders`), in which upstreams without a place go
//! last until ordered.
//!
//! A group is public, open to every customer account, or private, only
//! for the accounts (teams or people) assigned it (`accounts`).

use std::sync::Arc;

use axum::Json;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, RawQuery, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use fastllm_store::{
    ClaudeApproval, GroupAssignment, GroupOrgAssignment, GroupRecord, GroupRef, GroupVisibility,
    UpstreamRef,
};
use serde::{Deserialize, Serialize};

use super::error::store_error;
use super::upstreams::{Membership, MembershipInput};
use super::{Admin, AdminError, audit, snapshot};
use crate::state::AppState;

/// An upstream group.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct Group {
    id: i64,
    /// Global, immutable identity.
    uid: String,
    /// Short public id (`grp_` and ten hex digits), used in the console's
    /// links.
    sid: String,
    name: String,
    description: Option<String>,
    /// Unix seconds.
    created_at: i64,
    /// Member upstreams, by id ascending, each at its place in the group's
    /// order: the default for every model.
    upstreams: Vec<Membership>,
    /// Models with an order of their own, by model: every upstream placed
    /// for it. A member serving the model but not listed goes after all
    /// of these, until ordered.
    model_orders: Vec<ModelOrderView>,
    /// Ids of API keys limited to this group (among others).
    api_keys: Vec<i64>,
    /// `public`: every customer account may use it. `private`: only the
    /// accounts in `accounts`.
    visibility: &'static str,
    /// The customer accounts assigned this group, by id, each with the
    /// ratio it charges them. For a private group, the only ones that may
    /// use it.
    accounts: Vec<AccountRatio>,
    /// The organizations assigned this group, by id, each with the ratio
    /// it charges their teams (a team's own assignment comes first). For
    /// a private group, every team in one may use it.
    orgs: Vec<AccountRatio>,
    /// Price multiplier for requests served by this group's upstreams, in
    /// parts per million (1 000 000 is 1x, 1 200 000 is 1.2x).
    price_ratio: i64,
    /// Models the group withholds, sorted: its upstreams serve them, but
    /// an API key reaching them only through this group is refused them.
    disabled_models: Vec<String>,
    /// Requests its upstreams served over the last 24 hours.
    usage: GroupUsage,
    claude_approval_available: bool,
    claude_approval: ClaudeApprovalSettings,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum ClaudeApprovalSettings {
    Off,
    Allow,
    Model { upstream: i64, model: String },
}

impl From<ClaudeApproval> for ClaudeApprovalSettings {
    fn from(value: ClaudeApproval) -> Self {
        match value {
            ClaudeApproval::Off => Self::Off,
            ClaudeApproval::Allow => Self::Allow,
            ClaudeApproval::Model { upstream, model } => Self::Model { upstream, model },
        }
    }
}

/// An account assigned a group, and the ratio the group charges it.
#[derive(Debug, Clone, Copy, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct AccountRatio {
    id: i64,
    /// Parts per million, in place of the group's `price_ratio`; `null`:
    /// the group's.
    price_ratio: Option<i64>,
}

/// An account to assign a group to: its id, or `{id, price_ratio}` to
/// charge it its own ratio (parts per million; `null` or left out: the
/// group's).
#[derive(Debug, Clone, Copy, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(from = "AccountWire")]
pub(crate) struct AccountInput {
    id: i64,
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    price_ratio: Option<i64>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum AccountWire {
    Id(i64),
    Full {
        id: i64,
        #[serde(default)]
        price_ratio: Option<i64>,
    },
}

impl From<AccountWire> for AccountInput {
    fn from(w: AccountWire) -> Self {
        match w {
            AccountWire::Id(id) => Self {
                id,
                price_ratio: None,
            },
            AccountWire::Full { id, price_ratio } => Self { id, price_ratio },
        }
    }
}

/// `orgs` as the store takes them, each once (the last given wins).
fn org_assignments(orgs: &[AccountInput]) -> Vec<GroupOrgAssignment> {
    let mut out: Vec<GroupOrgAssignment> = Vec::with_capacity(orgs.len());
    for a in orgs {
        out.retain(|x| x.org != a.id);
        out.push(GroupOrgAssignment {
            org: a.id,
            price_ratio: a.price_ratio,
        });
    }
    out
}

/// `accounts` as the store takes them, each once (the last given wins).
fn assignments(accounts: &[AccountInput]) -> Vec<GroupAssignment> {
    let mut out: Vec<GroupAssignment> = Vec::with_capacity(accounts.len());
    for a in accounts {
        out.retain(|x| x.account != a.id);
        out.push(GroupAssignment {
            account: a.id,
            price_ratio: a.price_ratio,
        });
    }
    out.sort_unstable_by_key(|a| a.account);
    out
}

/// A model's own order in a group.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct ModelOrderView {
    model: String,
    /// By upstream id ascending.
    upstreams: Vec<Membership>,
}

/// A model's order to set in `PATCH /api/admin/groups/{id}`.
#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub(crate) struct ModelOrderInput {
    model: String,
    /// Every upstream's place for the model; `null` sends the model back
    /// to the group's order. Each must be a member serving the model; a
    /// place left out is the upstream's in the group's order.
    upstreams: Option<Vec<MembershipInput>>,
}

/// What a group's upstreams did over the last 24 hours.
#[derive(Debug, Clone, Default, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct GroupUsage {
    requests: u64,
    failed: u64,
    /// micro-USD charged.
    cost: i64,
}

impl Group {
    fn of(
        g: GroupRecord,
        usage: Option<&fastllm_store::GroupUsage>,
        accounts: Vec<GroupAssignment>,
        orgs: Vec<GroupOrgAssignment>,
        orders: Vec<fastllm_store::ModelOrder>,
        claude_approval_available: bool,
    ) -> Self {
        Self {
            claude_approval_available,
            claude_approval: g.claude_approval.into(),
            usage: usage.map_or_else(GroupUsage::default, |u| GroupUsage {
                requests: u.requests,
                failed: u.failed,
                cost: u.cost,
            }),
            id: g.id,
            uid: g.uid,
            sid: g.sid,
            name: g.name,
            description: g.description,
            created_at: g.created_at,
            upstreams: g
                .upstreams
                .into_iter()
                .map(|m| Membership::of(m.upstream, m.place))
                .collect(),
            model_orders: orders
                .into_iter()
                .map(|o| ModelOrderView {
                    model: o.model,
                    upstreams: o
                        .upstreams
                        .into_iter()
                        .map(|m| Membership::of(m.upstream, m.place))
                        .collect(),
                })
                .collect(),
            api_keys: g.api_keys,
            visibility: g.visibility.as_str(),
            accounts: accounts
                .into_iter()
                .map(|a| AccountRatio {
                    id: a.account,
                    price_ratio: a.price_ratio,
                })
                .collect(),
            orgs: orgs
                .into_iter()
                .map(|a| AccountRatio {
                    id: a.org,
                    price_ratio: a.price_ratio,
                })
                .collect(),
            price_ratio: g.price_ratio,
            disabled_models: g.disabled_models,
        }
    }
}

/// Body of `POST /api/admin/groups`.
#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateGroupRequest {
    /// Price multiplier, parts per million; 1x when omitted.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional))]
    price_ratio: Option<i64>,
    name: String,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    description: Option<String>,
    /// Initial members, each at its place (priority 0, standard weight when
    /// left out).
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(as = "Option<Vec<MembershipInput>>", optional))]
    upstreams: Vec<MembershipInput>,
    /// `public` or `private`; private when omitted.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional))]
    visibility: Option<String>,
    /// Customer accounts to assign it to, each at the group's ratio or its
    /// own.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(as = "Option<Vec<AccountInput>>", optional))]
    accounts: Vec<AccountInput>,
    /// Organizations to assign it to (each `id` an organization's), at
    /// the group's ratio or their own: every team in one may use it.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(as = "Option<Vec<AccountInput>>", optional))]
    orgs: Vec<AccountInput>,
}

/// Body of `PATCH /api/admin/groups/{id}`. Omitted fields are unchanged.
#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateGroupRequest {
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional))]
    name: Option<String>,
    /// New description; empty clears it.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional))]
    description: Option<String>,
    /// The members, replacing the current ones, each at its place (a
    /// place left out keeps a member's current one). Use this or
    /// `add_upstreams`/`remove_upstreams`, not both.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional))]
    upstreams: Option<Vec<MembershipInput>>,
    /// Members to add or move.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(as = "Option<Vec<MembershipInput>>", optional))]
    add_upstreams: Vec<MembershipInput>,
    /// Upstream ids to remove.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(as = "Option<Vec<i64>>", optional))]
    remove_upstreams: Vec<i64>,
    /// New price multiplier, parts per million.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional))]
    price_ratio: Option<i64>,
    /// Models whose order to set or clear; models not listed keep theirs.
    /// Applied after the members change.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(as = "Option<Vec<ModelOrderInput>>", optional))]
    model_orders: Vec<ModelOrderInput>,
    /// Models to withhold from the group's API keys (the upstreams keep
    /// serving them, for other groups).
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(as = "Option<Vec<String>>", optional))]
    disable_models: Vec<String>,
    /// Withheld models to give back.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(as = "Option<Vec<String>>", optional))]
    enable_models: Vec<String>,
    /// `public` or `private`. Turning a group private unbinds it from the
    /// API keys of accounts not assigned it.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional))]
    visibility: Option<String>,
    /// The customer accounts assigned the group, each at the group's
    /// ratio or its own, replacing the current ones. While it is private,
    /// an account left out loses it, and its API keys are unbound from it.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional))]
    accounts: Option<Vec<AccountInput>>,
    /// The organizations assigned the group (each `id` an
    /// organization's), replacing the current ones. While it is private,
    /// a team no longer covered loses it, as with `accounts`.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional))]
    orgs: Option<Vec<AccountInput>>,
}

fn visibility(s: Option<&str>) -> Result<Option<GroupVisibility>, AdminError> {
    s.map(|v| {
        GroupVisibility::from_name(v).ok_or_else(|| {
            AdminError::BadRequest(format!("visibility must be public or private, not `{v}`"))
        })
    })
    .transpose()
}

/// `?force=true` on `DELETE /api/admin/groups/{id}`: delete even if
/// API keys are limited to the group.
fn wants_force(query: Option<&str>) -> bool {
    query.is_some_and(|q| {
        q.split('&')
            .any(|kv| matches!(kv, "force" | "force=true" | "force=1"))
    })
}

async fn all(st: &AppState) -> Result<Vec<Group>, AdminError> {
    let groups = st.groups().list().await.map_err(store_error)?;
    let mut orders: std::collections::HashMap<i64, Vec<fastllm_store::ModelOrder>> =
        std::collections::HashMap::new();
    for o in st.groups().model_orders().await.map_err(store_error)? {
        orders.entry(o.group).or_default().push(o);
    }
    let since = fastllm_core::clock::unix_millis() - crate::admin::USAGE_WINDOW_MS;
    let usage: std::collections::HashMap<i64, fastllm_store::GroupUsage> = st
        .group_log_usage(since)
        .await
        .map_err(store_error)?
        .into_iter()
        .map(|u| (u.group_id, u))
        .collect();
    let mut accounts = st.groups().all_accounts().await.map_err(store_error)?;
    let mut orgs = st.groups().all_orgs().await.map_err(store_error)?;
    Ok(groups
        .into_iter()
        .map(|g| {
            let u = usage.get(&g.id);
            let a = accounts.remove(&g.id).unwrap_or_default();
            let os = orgs.remove(&g.id).unwrap_or_default();
            let o = orders.remove(&g.id).unwrap_or_default();
            let available = st.group_has_claude(g.id);
            Group::of(g, u, a, os, o, available)
        })
        .collect())
}

async fn get(st: &AppState, id: i64) -> Result<Group, AdminError> {
    all(st)
        .await?
        .into_iter()
        .find(|g| g.id == id)
        .ok_or_else(|| AdminError::NotFound(format!("group {id} not found")))
}

/// The group as recorded in the audit log: its settings and members, not
/// its usage or creation time.
fn audit_snapshot(g: &Group) -> Option<serde_json::Value> {
    let mut v = snapshot(g)?;
    if let Some(o) = v.as_object_mut() {
        o.remove("usage");
        o.remove("claude_approval_available");
        o.remove("created_at");
    }
    Some(v)
}

pub(super) async fn list(
    _: Admin,
    State(st): State<Arc<AppState>>,
) -> Result<Json<Vec<Group>>, AdminError> {
    Ok(Json(all(&st).await?))
}

pub(super) async fn create(
    who: Admin,
    State(st): State<Arc<AppState>>,
    body: Result<Json<CreateGroupRequest>, JsonRejection>,
) -> Result<Response, AdminError> {
    let Json(body) = body.map_err(|e| AdminError::BadRequest(e.body_text()))?;
    let vis = visibility(body.visibility.as_deref())?;
    let groups = st.groups();
    let id = groups
        .create(&body.name, body.description.as_deref())
        .await
        .map_err(store_error)?;
    if let Some(v) = vis {
        groups
            .set_visibility(&GroupRef::Id(id), v)
            .await
            .map_err(store_error)?;
    }
    if !body.accounts.is_empty() || !body.orgs.is_empty() {
        groups
            .set_grants(
                &GroupRef::Id(id),
                Some(&assignments(&body.accounts)),
                Some(&org_assignments(&body.orgs)),
            )
            .await
            .map_err(store_error)?;
    }
    for m in body.upstreams {
        groups
            .add_upstream(&GroupRef::Id(id), &UpstreamRef::Id(m.id), m.place(None))
            .await
            .map_err(store_error)?;
    }
    if let Some(ratio) = body.price_ratio {
        st.store()
            .pricing()
            .set_group_ratio(id, ratio)
            .await
            .map_err(store_error)?;
    }
    super::reload_routes(&st).await?;
    tracing::info!(group = id, "upstream group created");
    let view = get(&st, id).await?;
    audit(
        &st,
        &who,
        "group.create",
        "group",
        Some(id),
        None,
        audit_snapshot(&view),
    )
    .await;
    Ok((StatusCode::CREATED, Json(view)).into_response())
}

pub(super) async fn update(
    who: Admin,
    State(st): State<Arc<AppState>>,
    Path(id): Path<i64>,
    body: Result<Json<UpdateGroupRequest>, JsonRejection>,
) -> Result<Json<Group>, AdminError> {
    let Json(body) = body.map_err(|e| AdminError::BadRequest(e.body_text()))?;
    let vis = visibility(body.visibility.as_deref())?;
    let groups = st.groups();
    let group = GroupRef::Id(id);
    let before = get(&st, id).await?;
    if body.upstreams.is_some()
        && (!body.add_upstreams.is_empty() || !body.remove_upstreams.is_empty())
    {
        return Err(AdminError::BadRequest(
            "give `upstreams`, or `add_upstreams`/`remove_upstreams`, not both".into(),
        ));
    }
    if let Some(name) = &body.name {
        groups.rename(&group, name).await.map_err(store_error)?;
    }
    if let Some(d) = &body.description {
        groups.describe(&group, d).await.map_err(store_error)?;
    }
    let (add, remove): (Vec<MembershipInput>, Vec<i64>) = match body.upstreams {
        Some(want) => {
            let gone = before
                .upstreams
                .iter()
                .map(|m| m.id)
                .filter(|c| !want.iter().any(|w| w.id == *c))
                .collect();
            (want, gone)
        }
        None => (body.add_upstreams, body.remove_upstreams),
    };
    for m in add {
        let now = before
            .upstreams
            .iter()
            .find(|c| c.id == m.id)
            .map(|c| fastllm_store::Place {
                priority: c.priority,
                weight: c.weight,
            });
        let want = m.place(now);
        if now != Some(want) {
            groups
                .add_upstream(&group, &UpstreamRef::Id(m.id), want)
                .await
                .map_err(store_error)?;
        }
    }
    for ch in remove {
        groups
            .remove_upstream(&group, &UpstreamRef::Id(ch))
            .await
            .map_err(store_error)?;
    }
    if let Some(ratio) = body.price_ratio {
        st.store()
            .pricing()
            .set_group_ratio(id, ratio)
            .await
            .map_err(store_error)?;
    }
    for (models, on) in [(&body.disable_models, false), (&body.enable_models, true)] {
        for m in models {
            groups
                .set_model_enabled(&group, m, on)
                .await
                .map_err(store_error)?;
        }
    }
    if !body.model_orders.is_empty() {
        // Places left out default to the upstream's in the group's order,
        // as it is now.
        let members: std::collections::HashMap<i64, fastllm_store::Place> = groups
            .list()
            .await
            .map_err(store_error)?
            .into_iter()
            .find(|g| g.id == id)
            .map(|g| {
                g.upstreams
                    .into_iter()
                    .map(|m| (m.upstream, m.place))
                    .collect()
            })
            .unwrap_or_default();
        for o in body.model_orders {
            match o.upstreams {
                None => {
                    groups
                        .clear_model_order(&group, &o.model)
                        .await
                        .map_err(store_error)?;
                }
                Some(chs) => {
                    let placed: Vec<(i64, fastllm_store::Place)> = chs
                        .iter()
                        .map(|m| (m.id, m.place(members.get(&m.id).copied())))
                        .collect();
                    groups
                        .set_model_order(&group, &o.model, &placed)
                        .await
                        .map_err(store_error)?;
                }
            }
        }
    }
    // Accounts and organizations first, then visibility: a group turned
    // private together with them unbinds only the API keys of those left out.
    let mut unbound = Vec::new();
    if body.accounts.is_some() || body.orgs.is_some() {
        let accounts = body.accounts.as_deref().map(assignments);
        let orgs = body.orgs.as_deref().map(org_assignments);
        unbound.extend(
            groups
                .set_grants(&group, accounts.as_deref(), orgs.as_deref())
                .await
                .map_err(store_error)?,
        );
    }
    if let Some(v) = vis {
        unbound.extend(
            groups
                .set_visibility(&group, v)
                .await
                .map_err(store_error)?,
        );
    }
    if !unbound.is_empty() {
        tracing::info!(group = id, api_keys = ?unbound, "private group taken from API keys");
    }
    super::reload_routes(&st).await?;
    tracing::info!(group = id, "upstream group updated");
    let view = get(&st, id).await?;
    audit(
        &st,
        &who,
        "group.update",
        "group",
        Some(id),
        audit_snapshot(&before),
        audit_snapshot(&view),
    )
    .await;
    Ok(Json(view))
}

pub(super) async fn update_claude_approval(
    who: Admin,
    State(st): State<Arc<AppState>>,
    Path(id): Path<i64>,
    body: Result<Json<ClaudeApprovalSettings>, JsonRejection>,
) -> Result<Json<Group>, AdminError> {
    let Json(body) = body.map_err(|e| AdminError::BadRequest(e.body_text()))?;
    let before = get(&st, id).await?;
    if !matches!(body, ClaudeApprovalSettings::Off) && !before.claude_approval_available {
        return Err(AdminError::BadRequest(
            "this group has no active Anthropic Messages upstream".into(),
        ));
    }
    let approval = match body {
        ClaudeApprovalSettings::Off => ClaudeApproval::Off,
        ClaudeApprovalSettings::Allow => ClaudeApproval::Allow,
        ClaudeApprovalSettings::Model { upstream, model } => {
            let model = model.trim().to_owned();
            if model.len() > 255 || st.group_classifier_protocol(id, upstream, &model).is_none() {
                return Err(AdminError::BadRequest(
                    "select an available conversation model on an upstream in this group".into(),
                ));
            }
            if st.ledger.model_price(&model).is_none() {
                return Err(AdminError::BadRequest(
                    "the approval model needs a configured price".into(),
                ));
            }
            ClaudeApproval::Model { upstream, model }
        }
    };
    st.groups()
        .set_claude_approval(id, &approval)
        .await
        .map_err(store_error)?;
    let view = get(&st, id).await?;
    audit(
        &st,
        &who,
        "group.claude_approval",
        "group",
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
    RawQuery(query): RawQuery,
) -> Result<StatusCode, AdminError> {
    let force = wants_force(query.as_deref());
    let before = get(&st, id).await?;
    let refused = st
        .groups()
        .delete(&GroupRef::Id(id), force)
        .await
        .map_err(store_error)?;
    if let Some(in_use) = refused {
        let ids: Vec<String> = in_use.api_keys.iter().map(i64::to_string).collect();
        return Err(AdminError::Conflict(format!(
            "group {id} is used by API keys {}; they would lose its upstreams. \
             Pass ?force=true to delete it anyway",
            ids.join(", ")
        )));
    }
    super::reload_routes(&st).await?;
    tracing::info!(group = id, force, "upstream group deleted");
    audit(
        &st,
        &who,
        "group.delete",
        "group",
        Some(id),
        audit_snapshot(&before),
        None,
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn force_flag() {
        assert!(wants_force(Some("force=true")));
        assert!(wants_force(Some("x=1&force")));
        assert!(!wants_force(Some("force=false")));
        assert!(!wants_force(None));
    }
}
