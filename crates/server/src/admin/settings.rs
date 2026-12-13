//! Settings of the platform, of a customer account and of a person.
//!
//! * `/api/admin/settings`: the platform's. Owners change them;
//!   operators and viewers see them (`Area::Settings`).
//! * `/api/admin/portal/settings`: the account the request acts in.
//!   Every member sees them; owners and admins change them
//!   (`PortalAction::ManageSettings`).
//! * `/api/admin/me/settings`: the signed-in person's own.
//! * `/api/admin/users/{id}/settings`: an account's, for the platform.
//!
//! A `PATCH` body is an object of `key: value`; `null` resets a setting to
//! its default. Every key is checked before anything is written, and a bad
//! one fails the whole request with 400 naming it.

use std::sync::Arc;

use axum::Json;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use fastllm_core::access::PortalAction;
use fastllm_core::settings::{self, Kind, Level, Values};
use fastllm_store::{SettingChange, SettingsScope};
use serde::Serialize;
use serde_json::{Map, Value};

use super::error::store_error;
use super::{Admin, AdminError, Caller, Customer, audit};
use crate::state::AppState;

/// One setting and its current value.
#[derive(Debug, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct SettingView {
    key: &'static str,
    /// The value in effect: the stored one, else the default.
    #[cfg_attr(feature = "ts", ts(type = "unknown"))]
    value: Value,
    #[cfg_attr(feature = "ts", ts(type = "unknown"))]
    default: Value,
    kind: SettingKind,
}

/// What values a setting takes, for the console to pick a control.
#[derive(Debug, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "type", rename_all = "snake_case")]
pub(crate) enum SettingKind {
    Bool,
    /// A whole number in `min..=max`.
    Int {
        min: i64,
        max: i64,
    },
    /// One of `values`.
    Enum {
        values: Vec<&'static str>,
    },
    /// Ids, e.g. of groups.
    IdList,
    /// `+08:00`, `-05:30`; `UTC` is accepted and stored as `+00:00`.
    UtcOffset,
}

impl From<Kind> for SettingKind {
    fn from(k: Kind) -> Self {
        match k {
            Kind::Bool => Self::Bool,
            Kind::Int { min, max } => Self::Int { min, max },
            Kind::Enum(values) => Self::Enum {
                values: values.to_vec(),
            },
            Kind::IdList => Self::IdList,
            Kind::UtcOffset => Self::UtcOffset,
        }
    }
}

/// The settings of one platform, account or person.
#[derive(Debug, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct Settings {
    /// Every setting of the level, in registry order.
    settings: Vec<SettingView>,
    /// Whether the caller may change them.
    can_edit: bool,
}

fn view(level: Level, values: &Values, can_edit: bool) -> Settings {
    Settings {
        settings: settings::of(level)
            .map(|d| SettingView {
                key: d.key,
                value: values.get(d.key),
                default: d.default_value(),
                kind: d.kind.into(),
            })
            .collect(),
        can_edit,
    }
}

async fn read(st: &AppState, scope: SettingsScope, can_edit: bool) -> Result<Settings, AdminError> {
    let values = st
        .store()
        .settings()
        .values(scope)
        .await
        .map_err(store_error)?;
    Ok(view(scope.level(), &values, can_edit))
}

/// The body of a `PATCH`: `key: value`, `null` to reset.
fn changes(
    body: Result<Json<Map<String, Value>>, JsonRejection>,
) -> Result<Vec<(String, Option<Value>)>, AdminError> {
    let Json(body) = body.map_err(|e| AdminError::BadRequest(e.body_text()))?;
    if body.is_empty() {
        return Err(AdminError::BadRequest("nothing to update".into()));
    }
    Ok(body
        .into_iter()
        .map(|(k, v)| (k, (!v.is_null()).then_some(v)))
        .collect())
}

/// Writes `changes` and records them in the audit log: one entry per
/// request, with only the keys that changed.
async fn write(
    st: &AppState,
    who: &Admin,
    scope: SettingsScope,
    changes: &[(String, Option<Value>)],
) -> Result<(), AdminError> {
    let done = st
        .store()
        .settings()
        .set(scope, changes)
        .await
        .map_err(store_error)?;
    if done.is_empty() {
        return Ok(());
    }
    // The values in effect before and after: a reset shows the default.
    let level = scope.level();
    let side = |pick: fn(&SettingChange) -> &Option<Value>| {
        Value::Object(
            done.iter()
                .map(|c| {
                    let v = pick(c).clone().unwrap_or_else(|| {
                        settings::find(level, &c.key).map_or(Value::Null, |d| d.default_value())
                    });
                    (c.key.clone(), v)
                })
                .collect(),
        )
    };
    let id = match scope {
        SettingsScope::Platform => None,
        SettingsScope::Account(id) | SettingsScope::Identity(id) => Some(id),
    };
    audit(
        st,
        who,
        "settings.update",
        "settings",
        id,
        Some(side(|c| &c.before)),
        Some(side(|c| &c.after)),
    )
    .await;
    Ok(())
}

/// `GET /api/admin/settings`.
pub(super) async fn platform_get(
    who: Admin,
    State(st): State<Arc<AppState>>,
) -> Result<Json<Settings>, AdminError> {
    let can_edit =
        fastllm_core::access::allowed(who.role, fastllm_core::access::Area::Settings, true);
    Ok(Json(read(&st, SettingsScope::Platform, can_edit).await?))
}

/// `PATCH /api/admin/settings`: takes effect at once.
pub(super) async fn platform_patch(
    who: Admin,
    State(st): State<Arc<AppState>>,
    body: Result<Json<Map<String, Value>>, JsonRejection>,
) -> Result<Json<Settings>, AdminError> {
    let changes = changes(body)?;
    write(&st, &who, SettingsScope::Platform, &changes).await?;
    st.reload_platform().await.map_err(AdminError::internal)?;
    Ok(Json(read(&st, SettingsScope::Platform, true).await?))
}

/// `GET /api/admin/users/{id}/settings`: an account's, as the platform
/// sees them. Read only: they are the account's to change.
pub(super) async fn account_get(
    State(st): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> Result<Json<Settings>, AdminError> {
    st.accounts().user(id).await.map_err(store_error)?;
    Ok(Json(read(&st, SettingsScope::Account(id), false).await?))
}

/// `GET /api/admin/portal/settings`.
pub(super) async fn portal_get(
    who: Customer,
    State(st): State<Arc<AppState>>,
) -> Result<Json<Settings>, AdminError> {
    let can_edit = who.require(PortalAction::ManageSettings).is_ok();
    Ok(Json(
        read(&st, SettingsScope::Account(who.account), can_edit).await?,
    ))
}

/// `PATCH /api/admin/portal/settings`.
pub(super) async fn portal_patch(
    who: Customer,
    State(st): State<Arc<AppState>>,
    body: Result<Json<Map<String, Value>>, JsonRejection>,
) -> Result<Json<Settings>, AdminError> {
    who.require(PortalAction::ManageSettings)?;
    let changes = changes(body)?;
    let scope = SettingsScope::Account(who.account);
    write(&st, &who.by, scope, &changes).await?;
    Ok(Json(read(&st, scope, true).await?))
}

/// `GET /api/admin/me/settings`.
pub(super) async fn me_get(
    who: Caller,
    State(st): State<Arc<AppState>>,
) -> Result<Json<Settings>, AdminError> {
    let scope = SettingsScope::Identity(who.identity()?);
    Ok(Json(read(&st, scope, true).await?))
}

/// `PATCH /api/admin/me/settings`.
pub(super) async fn me_patch(
    who: Caller,
    State(st): State<Arc<AppState>>,
    body: Result<Json<Map<String, Value>>, JsonRejection>,
) -> Result<Json<Settings>, AdminError> {
    let scope = SettingsScope::Identity(who.identity()?);
    let changes = changes(body)?;
    write(&st, who.audit_as(), scope, &changes).await?;
    Ok(Json(read(&st, scope, true).await?))
}
