//! Admin API under `/api/admin`, used by the web UI.
//!
//! Two ways to authenticate:
//! - Scripts send a member's personal access token (`fl-pat-...`) as
//!   `Authorization: Bearer` on every request, acting as that member
//!   within the token's scopes.
//! - People sign in to the console with a username and password and from
//!   then on hold a short-lived access token and a rotating refresh
//!   token, both in `HttpOnly` cookies (see [`session`]); page scripts
//!   never hold either. Before the platform has any member, the console
//!   offers to create the first owner (`/api/admin/setup`).
//!
//! Errors are JSON:
//! `{"error": {"code": "...", "message": "..."}}`.
//!
//! Requests that change state must not come from another site. Cookies are
//! `SameSite=Strict`, and on top of that any request carrying an `Origin`
//! header must name this host (checked in [`same_origin`]).

mod access;
mod account_members;
mod api_keys;
mod auth;
mod cookies;
pub(crate) mod error;
mod groups;
mod info;
mod invites;
mod login;
mod logs;
mod me;
mod members;
mod orgs;
mod payment_operations;
mod portal;
pub(crate) mod price_catalog;
mod prices;
mod projects;
mod reports;
mod serde_util;
pub(crate) mod session;
mod sessions;
mod settings;
mod subscriptions;
pub(crate) mod suppliers;
mod sync_keys;
pub(crate) mod top_up_packages;
#[cfg(feature = "ts")]
mod ts;
mod upstreams;
mod users;
mod wallet;

use std::sync::Arc;

use axum::Router;
use axum::extract::{FromRequestParts, State};
use axum::http::Method;
use axum::response::Response;
use axum::routing::{get, patch, post, put};
use fastllm_core::access::Area;
use serde::Serialize;

use self::auth::user_agent;
pub(crate) use self::auth::{Admin, Caller, Customer, Peer};
use self::cookies::{is_safe, same_origin};
use self::error::UNAUTHORIZED;
pub(crate) use self::error::{AdminError, store_error};
use self::info::info;
pub(crate) use self::login::LoginLimiter;
use self::login::{Principal, login, logout, refresh, setup, setup_state, signup, start_session};
pub(crate) use self::portal::PortalModelPrice;
#[cfg(feature = "ts")]
pub(crate) use self::ts::typescript_decls;
use crate::state::AppState;

/// A query string's parameters, percent-decoded.
pub(crate) fn query_params(q: Option<&str>) -> std::collections::HashMap<String, String> {
    reports::params(q)
}

/// Usage shown next to upstreams, groups and API keys is summed over this
/// window.
const USAGE_WINDOW_MS: i64 = 24 * 3_600_000;

pub(crate) fn router(st: Arc<AppState>) -> Router<Arc<AppState>> {
    let guarded = Router::new()
        .route("/upstreams", get(upstreams::list).post(upstreams::create))
        .route("/upstreams/models", post(upstreams::list_models))
        .route("/upstreams/test", post(upstreams::test_draft))
        .route("/upstreams/batch", post(upstreams::create_batch))
        .route("/upstreams/tags", get(reports::upstream_tags))
        .route(
            "/upstreams/{id}",
            put(upstreams::update)
                .patch(upstreams::toggle)
                .delete(upstreams::delete),
        )
        .route("/upstreams/{id}/test", post(upstreams::test))
        .route(
            "/upstreams/{id}/cost-ratio",
            get(upstreams::cost_ratio).put(upstreams::set_cost_ratio),
        )
        .route(
            "/upstreams/{id}/models/{model}",
            axum::routing::delete(upstreams::delete_model),
        )
        .route(
            "/upstreams/{id}/listing/check",
            post(upstreams::check_listing),
        )
        .route(
            "/upstreams/{id}/listing/apply",
            post(upstreams::apply_listing),
        )
        .route("/upstreams/{id}/history", get(upstreams::history))
        .route("/upstreams/{id}/usage", get(logs::upstream_usage))
        .route(
            "/upstreams/{id}/model-prices",
            get(prices::model_table::upstream),
        )
        .route("/api-keys", get(api_keys::list).post(api_keys::create))
        .route("/api-keys/accounts", get(api_keys::accounts))
        .route("/api-keys/groups", get(api_keys::groups))
        .route(
            "/api-keys/{id}",
            patch(api_keys::update).delete(api_keys::delete),
        )
        .route("/api-keys/{id}/history", get(api_keys::history))
        .route("/api-keys/{id}/models", get(api_keys::models))
        .route("/api-keys/{id}/usage", get(logs::api_key_usage))
        .route("/api-keys/{id}/secret", post(api_keys::secret))
        .route("/api-keys/{id}/regenerate", post(api_keys::regenerate))
        .route("/groups", get(groups::list).post(groups::create))
        .route("/groups/{id}", patch(groups::update).delete(groups::delete))
        .route("/groups/{id}/model-prices", get(prices::model_table::group))
        .route(
            "/groups/{id}/claude-approval",
            put(groups::update_claude_approval),
        )
        .route("/logs", get(logs::list))
        .route("/logs/facets", get(logs::facets))
        .route("/logs/accounts", get(logs::log_accounts))
        .route("/usage", get(logs::usage))
        .route("/usage/buckets", get(logs::usage_buckets))
        .route("/usage/daily", get(logs::usage_daily))
        .route("/audit", get(logs::audit_list))
        .route("/audit/facets", get(logs::audit_facets))
        .route("/audit/actors", get(logs::audit_actors))
        .route("/reports/spend", get(reports::platform_spend))
        .route("/tags", get(reports::platform_tags))
        .route("/users", get(users::list_users).post(users::create_user))
        .route(
            "/users/{id}",
            patch(users::update_user).delete(users::delete_user),
        )
        .route("/users/{id}/history", get(users::user_history))
        .route(
            "/top-up-packages",
            get(top_up_packages::list).post(top_up_packages::create),
        )
        .route(
            "/top-up-packages/{id}",
            axum::routing::put(top_up_packages::update),
        )
        .route(
            "/users/{id}/payment-orders",
            get(crate::payments::admin_orders),
        )
        .route("/payments/orders", get(payment_operations::orders))
        .route("/payments/orders/{id}", get(payment_operations::order))
        .route("/payments/cash", get(payment_operations::cash))
        .route(
            "/users/{id}/payment-orders/{order}/cancel",
            post(crate::payments::admin_cancel),
        )
        .route(
            "/users/{id}/payment-orders/{order}/refresh",
            post(crate::payments::admin_refresh),
        )
        .route(
            "/users/{id}/payment-orders/{order}/refund",
            post(crate::payments::admin_refund),
        )
        .route(
            "/users/{id}/payment-orders/{order}/refund/resolve",
            post(crate::payments::admin_resolve_refund),
        )
        .route(
            "/redeem-codes",
            get(wallet::list_codes).post(wallet::issue_codes),
        )
        .route(
            "/redeem-codes/{id}",
            axum::routing::delete(wallet::revoke_code),
        )
        .route("/users/{id}/settings", get(settings::account_get))
        .route(
            "/settings",
            get(settings::platform_get).patch(settings::platform_patch),
        )
        .route("/users/{id}/usage", get(logs::account_usage))
        .route("/prices", get(prices::list_prices).put(prices::put_price))
        .route("/price-catalog", get(price_catalog::current))
        .route("/price-catalog/suppliers", get(price_catalog::suppliers))
        .route("/price-catalog/sources", get(price_catalog::sources))
        .route("/price-catalog/check", post(price_catalog::check))
        .route("/price-catalog/apply", post(price_catalog::apply))
        .route("/price-catalog/rollback", post(price_catalog::rollback))
        .route(
            "/prices/{*model}",
            axum::routing::delete(prices::delete_price),
        )
        .route("/members", get(members::list).post(members::create))
        .route("/members/candidates", get(members::candidates))
        .route("/suppliers", get(suppliers::list).post(suppliers::create))
        .route(
            "/suppliers/{id}",
            patch(suppliers::update).delete(suppliers::delete),
        )
        .route("/suppliers/{id}/groups", get(suppliers::groups))
        .route(
            "/suppliers/{id}/groups/{uid}/upstreams",
            get(suppliers::browse),
        )
        .route("/suppliers/{id}/sync", post(suppliers::sync))
        .route(
            "/subscriptions",
            get(subscriptions::list).post(subscriptions::create),
        )
        .route(
            "/subscriptions/{id}",
            patch(subscriptions::update).delete(subscriptions::delete),
        )
        .route("/subscriptions/{id}/run", post(subscriptions::run))
        .route("/sync-keys", get(sync_keys::list).post(sync_keys::create))
        .route(
            "/sync-keys/{id}",
            patch(sync_keys::update).delete(sync_keys::delete),
        )
        .route(
            "/members/{id}",
            patch(members::update).delete(members::delete),
        )
        .route(
            "/users/{id}/members",
            get(account_members::account_list).post(account_members::account_create),
        )
        .route(
            "/users/{id}/members/{member}",
            patch(account_members::account_update).delete(account_members::account_delete),
        )
        .route("/users/{id}/invites", post(invites::platform_create))
        .route("/projects", get(projects::list).post(projects::create))
        .route(
            "/projects/{id}",
            get(projects::get)
                .patch(projects::update)
                .delete(projects::delete),
        )
        .route(
            "/projects/{id}/teams/{team}",
            axum::routing::put(projects::add_team).delete(projects::remove_team),
        )
        .route("/projects/{id}/usage", get(projects::usage))
        .route("/projects/{id}/api-keys", get(projects::api_keys))
        .route("/orgs", get(orgs::list).post(orgs::create))
        .route(
            "/orgs/{id}",
            get(orgs::get).patch(orgs::update).delete(orgs::delete),
        )
        .route("/orgs/{id}/teams", get(orgs::teams))
        .route("/orgs/{id}/spend", get(orgs::spend))
        .route(
            "/orgs/{id}/teams/{team}",
            axum::routing::delete(orgs::remove_team),
        )
        .route("/orgs/{id}/admins", get(orgs::admins).post(orgs::add_admin))
        .route(
            "/orgs/{id}/admins/{login}",
            axum::routing::delete(orgs::remove_admin),
        )
        .route("/logins/suggest", get(users::suggest_login))
        .route("/logins/check", get(users::check_login))
        .route_layer(axum::middleware::from_fn_with_state(
            st.clone(),
            enforce_roles,
        ));
    Router::new()
        .route("/info", get(info))
        .route("/session", post(login).delete(logout))
        .route("/setup", get(setup_state).post(setup))
        .route("/session/refresh", post(refresh))
        .route("/signup", post(signup))
        .route("/me", get(me::me).patch(me::update_me))
        .route("/me/account", get(me::my_account))
        .route("/me/accounts", post(me::create_my_account))
        .route(
            "/me/settings",
            get(settings::me_get).patch(settings::me_patch),
        )
        .route("/invites/{code}", get(invites::peek).post(invites::accept))
        .route(
            "/me/sessions",
            get(sessions::list).delete(sessions::delete_others),
        )
        .route("/me/sessions/{id}", axum::routing::delete(sessions::delete))
        .route("/me/tokens", get(access::list).post(access::create))
        .route("/me/tokens/{id}", axum::routing::delete(access::delete))
        // Customer members' own console: each handler takes a
        // [`Customer`], so platform callers are refused there.
        .route("/portal/account", get(portal::account))
        .route("/portal/wallet", get(wallet::history))
        .route("/portal/wallet/redeem", post(wallet::redeem))
        .route(
            "/portal/wallet/orders",
            get(crate::payments::orders).post(crate::payments::create),
        )
        .route(
            "/portal/wallet/orders/{order}/cancel",
            post(crate::payments::wallet_cancel),
        )
        .route(
            "/portal/wallet/orders/{order}/refresh",
            post(crate::payments::refresh),
        )
        .route("/portal/reach", get(portal::reach))
        .route(
            "/portal/settings",
            get(settings::portal_get).patch(settings::portal_patch),
        )
        .route(
            "/portal/api-keys",
            get(portal::list_api_keys).post(portal::create_api_key),
        )
        .route(
            "/portal/api-keys/{id}",
            patch(portal::update_api_key).delete(portal::delete_api_key),
        )
        .route("/portal/api-keys/{id}/secret", post(portal::api_key_secret))
        .route("/portal/api-keys/{id}/models", get(portal::api_key_models))
        .route(
            "/portal/api-keys/{id}/regenerate",
            post(portal::regenerate_api_key),
        )
        .route(
            "/portal/members",
            get(portal::list_members).post(portal::create_member),
        )
        .route("/portal/logins/suggest", get(portal::suggest_member_login))
        .route("/portal/logins/check", get(portal::check_member_login))
        .route(
            "/portal/members/{id}",
            patch(portal::update_member).delete(portal::delete_member),
        )
        .route("/portal/logs", get(logs::portal_list))
        .route("/portal/logs/facets", get(logs::portal_facets))
        .route("/portal/usage/daily", get(logs::portal_usage_daily))
        .route("/portal/reports/spend", get(reports::portal_spend))
        .route("/portal/history", get(portal::history))
        .route("/portal/membership", axum::routing::delete(portal::leave))
        .route(
            "/portal/invites",
            get(invites::portal_list).post(invites::portal_create),
        )
        .route(
            "/portal/invites/{id}",
            axum::routing::delete(invites::portal_revoke),
        )
        // Projects: an organization's admins manage theirs; team members
        // see their teams'. Every handler checks which first.
        .route(
            "/portal/projects",
            get(projects::portal_list).post(projects::portal_create),
        )
        .route(
            "/portal/projects/{id}",
            get(projects::portal_get)
                .patch(projects::portal_update)
                .delete(projects::portal_delete),
        )
        .route(
            "/portal/projects/{id}/teams/{team}",
            axum::routing::put(projects::portal_add_team).delete(projects::portal_remove_team),
        )
        .route("/portal/projects/{id}/usage", get(projects::portal_usage))
        .route(
            "/portal/team/projects",
            post(projects::portal_create_team_project),
        )
        .route(
            "/portal/projects/{id}/api-keys",
            get(projects::portal_api_keys),
        )
        // An organization's admins: every handler checks they run it.
        .route("/portal/orgs", get(orgs::portal_list))
        .route("/portal/orgs/{id}/spend", get(orgs::portal_spend))
        .route(
            "/portal/orgs/{id}/teams",
            get(orgs::portal_teams).post(orgs::portal_create_team),
        )
        .route("/portal/orgs/{id}/admins", get(orgs::portal_admins))
        .route(
            "/portal/orgs/{id}/logins/suggest",
            get(orgs::portal_suggest_login),
        )
        .route(
            "/portal/orgs/{id}/logins/check",
            get(orgs::portal_check_login),
        )
        .route(
            "/portal/orgs/{id}/teams/{team}/members",
            get(orgs::portal_members).post(orgs::portal_add_member),
        )
        .route(
            "/portal/orgs/{id}/teams/{team}/members/{member}",
            patch(orgs::portal_update_member).delete(orgs::portal_delete_member),
        )
        .merge(guarded)
        .layer(axum::middleware::from_fn_with_state(
            st,
            refresh_shared_config,
        ))
}

/// The area a request under `/api/admin` touches, by its path (with the
/// prefix stripped), and whether it changes anything. Every guarded route
/// must be listed: an unknown one is refused.
pub(super) fn area_of(path: &str, method: &Method) -> Option<(Area, bool)> {
    let first = path.trim_start_matches('/').split('/').next()?;
    let area = match first {
        "upstreams" | "groups" | "sync-keys" | "suppliers" | "subscriptions" => Area::Upstreams,
        "api-keys" => Area::ApiKeys,
        "payments" => Area::Accounts,
        "users" | "logins" | "orgs" | "projects" | "redeem-codes" | "top-up-packages" => {
            Area::Accounts
        }
        "prices" | "price-catalog" => Area::Prices,
        "logs" | "usage" | "audit" | "reports" => Area::Logs,
        "tags" => Area::Accounts,
        "members" => Area::Members,
        "settings" => Area::Settings,
        _ => return None,
    };
    // Testing an upstream or listing an upstream's models sends requests to
    // the upstream with its key, so it counts as changing upstreams.
    let write = !is_safe(method) || path.ends_with("/test") || path == "/upstreams/models";
    Some((area, write))
}

/// Applies the role policy (`fastllm_core::access`) to every guarded
/// route, before its handler runs.
async fn refresh_shared_config(
    State(st): State<Arc<AppState>>,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Result<Response, AdminError> {
    st.refresh_shared_config()
        .await
        .map_err(AdminError::internal)?;
    Ok(next.run(request).await)
}

async fn enforce_roles(
    State(st): State<Arc<AppState>>,
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> Result<Response, AdminError> {
    let (mut parts, body) = req.into_parts();
    let who = Admin::from_request_parts(&mut parts, &st).await?;
    let path = parts.uri.path().to_owned();
    let Some((area, write)) = area_of(&path, &parts.method) else {
        return Err(AdminError::Forbidden(format!("no role may use {path}")));
    };
    who.require(area, write)?;
    Ok(next
        .run(axum::extract::Request::from_parts(parts, body))
        .await)
}

/// Records an admin action. A failure to write the audit entry is logged
/// but does not undo or fail the action, which has already happened.
pub(crate) async fn audit(
    st: &AppState,
    who: &Admin,
    action: &'static str,
    object_type: &'static str,
    object_id: Option<i64>,
    before: Option<serde_json::Value>,
    after: Option<serde_json::Value>,
) {
    // An edit that changed nothing (a form saved as it was) is not an
    // event worth recording.
    if let (Some(b), Some(a)) = (&before, &after)
        && b == a
    {
        return;
    }
    let entry = fastllm_store::AuditEntry {
        actor: who.actor.clone(),
        member: who.member.clone(),
        source: who.source,
        client: who.client.clone(),
        ip: who.ip.clone(),
        action,
        object_type,
        object_id,
        before,
        after,
    };
    if let Err(e) = st.audit_log().record(&entry).await {
        tracing::error!(error = %e, action, "writing the audit log failed");
    }
}

/// Rebuilds routing after a change to upstreams or groups.
async fn reload_routes(st: &AppState) -> Result<(), AdminError> {
    st.reload().await.map(drop).map_err(AdminError::internal)
}

/// Reloads API keys and the billing snapshot after a change to API
/// keys or memberships.
async fn reload_api_keys(st: &AppState) -> Result<(), AdminError> {
    st.reload_api_keys()
        .await
        .map(drop)
        .map_err(AdminError::internal)
}

/// Reloads the billing snapshot after a change to accounts or prices.
async fn reload_billing(st: &AppState) -> Result<(), AdminError> {
    st.reload_billing().await.map_err(AdminError::internal)
}

/// A snapshot of `v` for the audit log.
pub(crate) fn snapshot(v: &impl Serialize) -> Option<serde_json::Value> {
    serde_json::to_value(v).ok()
}
