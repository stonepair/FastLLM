//! `/api/admin/users`: the accounts that pay for API keys.
//!
//! Money is integer micro-USD on the wire (1 USD = 1 000 000), the same as
//! in the database, so no rounding happens between the two. Every change
//! reloads the billing snapshot before responding and is audited.

use std::sync::Arc;

use axum::Json;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use fastllm_store::{Role, UserRecord};
use serde::{Deserialize, Serialize};

use super::error::store_error;
use super::{Admin, AdminError, audit, snapshot};
use crate::state::AppState;

/// An account: who pays for API keys.
/// Served under `/api/admin/users` for compatibility.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct User {
    id: i64,
    /// Short public id (`acc_` and ten hex digits), used in the console's
    /// links.
    sid: String,
    name: String,
    /// `admin` or `user`.
    role: &'static str,
    /// `personal` (its owner alone) or `team` (members by invitation).
    kind: &'static str,
    enabled: bool,
    /// `prepaid` (refused once the balance is spent) or `postpaid` (only
    /// quotas bound it).
    billing: &'static str,
    /// micro-USD. Can be slightly negative: requests are settled after
    /// they finish. Only checked for prepaid accounts.
    balance: i64,
    /// Lifetime spend, micro-USD.
    spent: i64,
    /// Lifetime spending cap, micro-USD; `null`: none.
    quota: Option<i64>,
    /// Most requests per minute across the account's API keys; `null`: no
    /// limit.
    rpm_limit: Option<u32>,
    /// Most tokens (input plus output, cache reads excluded) per minute
    /// across the account's API keys; `null`: no limit.
    tpm_limit: Option<u64>,
    /// Requests and tokens counted this minute across its API keys.
    rate_now: super::api_keys::RateNow,
    /// Most members the account may have; `null`: no limit.
    member_limit: Option<u32>,
    /// `day`, `week` or `month`; `null`: no period quota.
    period: Option<&'static str>,
    /// Cap per period, micro-USD.
    period_quota: Option<i64>,
    /// Spent in the current period, micro-USD (settled charges; recent
    /// requests may still be settling).
    period_spent: i64,
    /// Unix seconds when the current period ends; `null` without a period.
    period_ends_at: Option<i64>,
    /// Percent of the period quota at which the account is flagged.
    alert_at: u8,
    remark: Option<String>,
    /// API keys billed to the account.
    api_keys: u32,
    /// Group ids the account's API keys may use, ascending.
    groups: Vec<i64>,
    /// Members who sign in to the account's portal.
    members: u32,
    /// The usernames its owners sign in with, by username: a personal
    /// account's one person, a team's administrators.
    owners: Vec<String>,
    /// The platform's `key: value` labels for sorting and reports.
    tags: Vec<super::reports::TagView>,
    /// The platform admin whose own account this is (their API keys are
    /// billed here); `null` for a customer's. Nobody signs in to it.
    admin: Option<AccountAdmin>,
    /// The organization a team is in; `null` for none.
    org: Option<AccountOrg>,
    /// For a personal account, the team accounts its person is in, by
    /// name; empty for a team.
    teams: Vec<AccountTeam>,
    /// Unix seconds.
    created_at: i64,
}

/// The organization a team account is in.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct AccountOrg {
    pub(crate) id: i64,
    pub(crate) sid: String,
    pub(crate) name: String,
}

/// A team a personal account's person is in.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct AccountTeam {
    id: i64,
    sid: String,
    name: String,
}

/// The platform admin an account belongs to.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct AccountAdmin {
    /// The identity's id.
    id: i64,
    username: String,
}

impl User {
    fn of(
        u: UserRecord,
        extra: Extra,
        rate_now: super::api_keys::RateNow,
        now: i64,
        tz: chrono::FixedOffset,
    ) -> Self {
        let period = u.quota.period;
        Self {
            id: u.id,
            sid: u.sid,
            role: u.role.as_str(),
            kind: u.kind.as_str(),
            enabled: u.enabled,
            billing: u.billing.as_str(),
            balance: u.balance,
            spent: u.spent,
            quota: u.quota.total,
            rpm_limit: u.rpm_limit,
            tpm_limit: u.tpm_limit,
            rate_now,
            member_limit: u.member_limit,
            period: period.map(|(p, _)| p.as_str()),
            period_quota: period.map(|(_, q)| q),
            period_spent: u.quota.spent_this_period(now, tz),
            period_ends_at: period.map(|(p, _)| p.end(now, tz)),
            alert_at: u.alert_at,
            remark: u.remark,
            api_keys: extra.api_keys,
            groups: extra.groups,
            members: extra.members,
            owners: extra.owners,
            tags: super::reports::views(extra.tags),
            admin: extra.admin,
            org: extra.org,
            teams: extra.teams,
            created_at: u.created_at,
            name: u.name,
        }
    }
}

/// What an account view counts from elsewhere.
#[derive(Debug, Default)]
struct Extra {
    api_keys: u32,
    groups: Vec<i64>,
    members: u32,
    owners: Vec<String>,
    tags: Vec<fastllm_store::Tag>,
    admin: Option<AccountAdmin>,
    org: Option<AccountOrg>,
    teams: Vec<AccountTeam>,
}

/// Body of `POST /api/admin/users`: an account and its owner, made
/// together so the account can be signed in to at once.
#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateUserRequest {
    name: String,
    /// Who signs in to it as its owner (a team's first administrator).
    owner: NewAccountOwner,
    /// `admin` or `user` (default).
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    role: Option<String>,
    /// Starting balance, micro-USD.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    balance: Option<i64>,
    /// `personal` (default) or `team`.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    kind: Option<String>,
    /// The organization a new team is in; only for a team.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    org_id: Option<i64>,
}

/// A new account's owner: an existing login by username (no password),
/// or a new login (with its first password, which they can change).
#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub(crate) struct NewAccountOwner {
    username: String,
    /// Creates the login with this password; omit to use an existing one.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    password: Option<String>,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    display_name: Option<String>,
}

impl NewAccountOwner {
    pub(super) fn username(&self) -> &str {
        &self.username
    }
    pub(super) fn password(&self) -> Option<&str> {
        self.password.as_deref()
    }
    pub(super) fn display_name(&self) -> Option<&str> {
        self.display_name.as_deref()
    }
}

/// Body of `PATCH /api/admin/users/{id}`. Omitted fields are unchanged.
#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateUserRequest {
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional))]
    name: Option<String>,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional))]
    enabled: Option<bool>,
    /// `prepaid` or `postpaid`.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional))]
    billing: Option<String>,
    /// micro-USD to add to the balance; negative to deduct.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional))]
    add_balance: Option<i64>,
    /// Lifetime cap in micro-USD, or `null` for none.
    #[serde(default, deserialize_with = "super::serde_util::present")]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    quota: Option<Option<i64>>,
    /// Period quota: `{"period": "month", "quota": 500000000}`, or `null`
    /// to remove it.
    #[serde(default, deserialize_with = "super::serde_util::present")]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    period_quota: Option<Option<PeriodQuota>>,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional))]
    alert_at: Option<u8>,
    #[serde(default, deserialize_with = "super::serde_util::present")]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    remark: Option<Option<String>>,
    /// Requests per minute across the account's API keys, or `null` for no
    /// limit. Omit to keep it.
    #[serde(default, deserialize_with = "super::serde_util::present")]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    rpm_limit: Option<Option<u32>>,
    /// Tokens per minute across the account's API keys, or `null` for no
    /// limit. Omit to keep it.
    #[serde(default, deserialize_with = "super::serde_util::present")]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    tpm_limit: Option<Option<u64>>,
    /// Most members, or `null` for no limit. Omit to keep it. Lowering it
    /// below the current count removes nobody; it only stops new members.
    #[serde(default, deserialize_with = "super::serde_util::present")]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    member_limit: Option<Option<u32>>,
    /// Group ids the account's API keys may use. Groups taken away are
    /// unbound from the account's API keys.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional))]
    groups: Option<Vec<i64>>,
    /// Replaces the account's tags.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional))]
    tags: Option<Vec<super::reports::TagView>>,
    /// `team` makes a personal account a team's. A team cannot become
    /// personal again.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional))]
    kind: Option<String>,
    /// The organization a team is in; `null` takes it out. A team is in
    /// one at most, so this moves it.
    #[serde(default, deserialize_with = "super::serde_util::present")]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    org_id: Option<Option<i64>>,
}

/// A spending cap per calendar period.
#[derive(Debug, Clone, Copy, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub(crate) struct PeriodQuota {
    /// `day`, `week` (Monday to Sunday) or `month`.
    period: PeriodName,
    /// micro-USD per period.
    quota: i64,
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub(crate) enum PeriodName {
    Day,
    Week,
    Month,
}

impl From<PeriodName> for fastllm_store::Period {
    fn from(p: PeriodName) -> Self {
        match p {
            PeriodName::Day => Self::Day,
            PeriodName::Week => Self::Week,
            PeriodName::Month => Self::Month,
        }
    }
}

impl PeriodQuota {
    pub(crate) fn to_store(self) -> (fastllm_store::Period, i64) {
        (self.period.into(), self.quota)
    }

    pub(crate) fn quota(self) -> i64 {
        self.quota
    }
}

/// API keys, groups and members of each account.
async fn extras(st: &AppState) -> Result<std::collections::HashMap<i64, Extra>, AdminError> {
    let mut n: std::collections::HashMap<i64, Extra> = std::collections::HashMap::new();
    for t in st.api_keys().list().await.map_err(store_error)? {
        if let Some(u) = t.user_id {
            n.entry(u).or_default().api_keys += 1;
        }
    }
    for (a, g) in st
        .accounts()
        .all_account_groups()
        .await
        .map_err(store_error)?
    {
        n.entry(a).or_default().groups = g;
    }
    let users = st.accounts().users().await.map_err(store_error)?;
    let orgs: std::collections::HashMap<i64, AccountOrg> = st
        .orgs()
        .list()
        .await
        .map_err(store_error)?
        .into_iter()
        .map(|o| {
            (
                o.id,
                AccountOrg {
                    id: o.id,
                    sid: o.sid,
                    name: o.name,
                },
            )
        })
        .collect();
    for u in &users {
        if let Some(org) = u.org_id.and_then(|o| orgs.get(&o)) {
            n.entry(u.id).or_default().org = Some(org.clone());
        }
    }
    let admins: std::collections::HashMap<i64, i64> = users
        .iter()
        .filter_map(|u| Some((u.admin_id?, u.id)))
        .collect();
    let members = st.members().list(None).await.map_err(store_error)?;
    // A personal account's person, and the teams that person is in.
    let sids: std::collections::HashMap<i64, &str> =
        users.iter().map(|u| (u.id, u.sid.as_str())).collect();
    let mut teams_of: std::collections::HashMap<i64, Vec<AccountTeam>> =
        std::collections::HashMap::new();
    for m in &members {
        if !m.platform && m.kind == fastllm_store::AccountKind::Team {
            teams_of
                .entry(m.identity_id)
                .or_default()
                .push(AccountTeam {
                    id: m.account_id,
                    sid: sids
                        .get(&m.account_id)
                        .copied()
                        .unwrap_or_default()
                        .to_owned(),
                    name: m.account_name.clone(),
                });
        }
    }
    for m in &members {
        if !m.platform
            && m.kind == fastllm_store::AccountKind::Personal
            && m.role == fastllm_store::MemberRole::Owner
            && let Some(ts) = teams_of.get(&m.identity_id)
        {
            let e = n.entry(m.account_id).or_default();
            e.teams.extend(ts.iter().cloned());
            e.teams.sort_by_key(|t| t.name.to_lowercase());
        }
    }
    for m in members {
        if m.platform {
            if let Some(&account) = admins.get(&m.identity_id) {
                n.entry(account).or_default().admin = Some(AccountAdmin {
                    id: m.identity_id,
                    username: m.username,
                });
            }
        } else {
            let e = n.entry(m.account_id).or_default();
            e.members += 1;
            if m.role == fastllm_store::MemberRole::Owner {
                e.owners.push(m.username);
            }
        }
    }
    for (a, t) in st
        .tags()
        .all(fastllm_store::Tagged::Account)
        .await
        .map_err(store_error)?
    {
        n.entry(a).or_default().tags = t;
    }
    Ok(n)
}

pub(super) async fn get_user(st: &AppState, id: i64) -> Result<User, AdminError> {
    let u = st.accounts().user(id).await.map_err(store_error)?;
    let extra = extras(st).await?.remove(&id).unwrap_or_default();
    let rate = super::api_keys::RateNow::load(st, &[fastllm_core::limits::Scope::Account(id)])
        .await
        .into_iter()
        .next()
        .unwrap_or_default();
    Ok(User::of(
        u,
        extra,
        rate,
        fastllm_core::clock::unix_secs(),
        st.time_zone(),
    ))
}

pub(super) async fn list_users(
    _: Admin,
    State(st): State<Arc<AppState>>,
) -> Result<Json<Vec<User>>, AdminError> {
    let users = st.accounts().users().await.map_err(store_error)?;
    let mut extras = extras(&st).await?;
    let now = fastllm_core::clock::unix_secs();
    let tz = st.time_zone();
    let scopes: Vec<_> = users
        .iter()
        .map(|u| fastllm_core::limits::Scope::Account(u.id))
        .collect();
    let rates = super::api_keys::RateNow::load(&st, &scopes).await;
    Ok(Json(
        users
            .into_iter()
            .zip(rates)
            .map(|(u, rate)| {
                let e = extras.remove(&u.id).unwrap_or_default();
                User::of(u, e, rate, now, tz)
            })
            .collect(),
    ))
}

/// The account as recorded in the audit log: its settings, not the
/// counters that move with every request.
fn audit_user(u: &User) -> Option<serde_json::Value> {
    let mut v = snapshot(u)?;
    if let Some(o) = v.as_object_mut() {
        for k in [
            "spent",
            "period_spent",
            "period_ends_at",
            "api_keys",
            "rate_now",
            "members",
            "owners",
            "teams",
            "admin",
        ] {
            o.remove(k);
        }
    }
    Some(v)
}

/// A login to start a new account with: a username nobody has and a
/// first password, both meant to be changed if the platform likes.
#[derive(Debug, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct SuggestedLogin {
    username: String,
    password: String,
    /// A short code that, after any of the words in `?prefixes=`, gives an
    /// account name nobody has: the console names new accounts in its
    /// reader's language, e.g. `个人账户 7F3K` or `Personal 7F3K`.
    code: String,
}

/// Whether a username can be given to a new login.
#[derive(Debug, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct LoginCheck {
    /// Well formed and not taken (in any case).
    free: bool,
    /// Why not: `taken` or `invalid`; `null` when free.
    problem: Option<&'static str>,
    /// The same, in words; `null` when free.
    reason: Option<String>,
}

/// `GET /api/admin/logins/suggest`: a fresh username and password for a
/// new account's owner. Nothing is reserved: the account is made only on
/// save, which checks the name again.
pub(super) async fn suggest_login(
    _: Admin,
    State(st): State<Arc<AppState>>,
    axum::extract::RawQuery(q): axum::extract::RawQuery,
) -> Result<Response, AdminError> {
    let username = st.members().suggest_username().await.map_err(store_error)?;
    let password = fastllm_store::suggest_password().map_err(AdminError::internal)?;
    // The words the console may put before the code: a code is kept only
    // when no account is named with any of them.
    let p = super::reports::params(q.as_deref());
    let prefixes: Vec<&str> = p
        .get("prefixes")
        .map(|v| {
            v.split(',')
                .map(str::trim)
                .filter(|w| !w.is_empty())
                .collect()
        })
        .unwrap_or_default();
    let billing = st.accounts();
    let mut code = None;
    for _ in 0..16 {
        let c = fastllm_store::suggest_code().map_err(AdminError::internal)?;
        let mut free = true;
        for w in &prefixes {
            if !billing
                .account_name_free(&format!("{w} {c}"))
                .await
                .map_err(store_error)?
            {
                free = false;
                break;
            }
        }
        if free {
            code = Some(c);
            break;
        }
    }
    let code = code.ok_or_else(|| AdminError::internal("no free account name"))?;
    let mut res = Json(SuggestedLogin {
        username,
        password,
        code,
    })
    .into_response();
    // A password: never cached.
    res.headers_mut().insert(
        axum::http::header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-store"),
    );
    Ok(res)
}

/// `GET /api/admin/logins/check?username=`: whether a username is free,
/// for the form to say so while it is typed.
pub(super) async fn check_login(
    _: Admin,
    st: State<Arc<AppState>>,
    q: axum::extract::RawQuery,
) -> Result<Json<LoginCheck>, AdminError> {
    login_check(&st, q).await
}

/// Whether `?username=` is free: the platform's and the portal's check.
pub(super) async fn login_check(
    State(st): &State<Arc<AppState>>,
    axum::extract::RawQuery(q): axum::extract::RawQuery,
) -> Result<Json<LoginCheck>, AdminError> {
    let p = super::reports::params(q.as_deref());
    let name = p.get("username").map_or("", String::as_str);
    Ok(Json(match st.members().username_free(name).await {
        Ok(true) => LoginCheck {
            free: true,
            problem: None,
            reason: None,
        },
        Ok(false) => LoginCheck {
            free: false,
            problem: Some("taken"),
            reason: Some(format!("username `{}` is taken", name.trim())),
        },
        Err(fastllm_store::StoreError::Invalid(m)) => LoginCheck {
            free: false,
            problem: Some("invalid"),
            reason: Some(m),
        },
        Err(e) => return Err(store_error(e)),
    }))
}

pub(super) async fn create_user(
    who: Admin,
    State(st): State<Arc<AppState>>,
    body: Result<Json<CreateUserRequest>, JsonRejection>,
) -> Result<Response, AdminError> {
    let Json(body) = body.map_err(|e| AdminError::BadRequest(e.body_text()))?;
    let role = match body.role.as_deref() {
        None => Role::User,
        Some(r) => Role::from_name(r).ok_or_else(|| {
            AdminError::BadRequest(format!("role must be admin or user, not `{r}`"))
        })?,
    };
    let kind = match body.kind.as_deref() {
        None => fastllm_store::AccountKind::Personal,
        Some(k) => fastllm_store::AccountKind::from_name(k).ok_or_else(|| {
            AdminError::BadRequest(format!("kind must be personal or team, not `{k}`"))
        })?,
    };
    let members = st.members();
    let hashed = body
        .owner
        .password
        .as_deref()
        .map(super::members::hash)
        .transpose()?;
    let owner = match &hashed {
        Some(h) => fastllm_store::NewOwner::New {
            username: &body.owner.username,
            display_name: body.owner.display_name.as_deref(),
            password_hash: h,
        },
        None => {
            let existing = members
                .identity_by_name(&body.owner.username)
                .await
                .map_err(store_error)?
                .ok_or_else(|| {
                    AdminError::BadRequest(format!(
                        "no login named `{}`; give a password to create one",
                        body.owner.username.trim()
                    ))
                })?;
            fastllm_store::NewOwner::Existing(existing.id)
        }
    };
    let owner = members
        .create_account_with_owner(&body.name, role, kind, owner)
        .await
        .map_err(store_error)?;
    let id = owner.account_id;
    if let Some(org) = body.org_id
        && let Err(e) = st.orgs().set_team_org(id, Some(org)).await
    {
        // The account was made a moment ago; nothing else uses it.
        let _ = st.accounts().delete_user(id).await;
        return Err(store_error(e));
    }
    let billing = st.accounts();
    if let Some(b) = body.balance.filter(|b| *b != 0) {
        billing.adjust_balance(id, b).await.map_err(store_error)?;
    }
    super::reload_billing(&st).await?;
    let view = get_user(&st, id).await?;
    audit(
        &st,
        &who,
        "user.create",
        "user",
        Some(id),
        None,
        audit_user(&view).map(|mut v| {
            if let Some(o) = v.as_object_mut() {
                o.insert("owner".into(), owner.username.clone().into());
            }
            v
        }),
    )
    .await;
    Ok((StatusCode::CREATED, Json(view)).into_response())
}

pub(super) async fn update_user(
    who: Admin,
    State(st): State<Arc<AppState>>,
    Path(id): Path<i64>,
    body: Result<Json<UpdateUserRequest>, JsonRejection>,
) -> Result<Json<User>, AdminError> {
    let Json(body) = body.map_err(|e| AdminError::BadRequest(e.body_text()))?;
    let billing_mode = match body.billing.as_deref() {
        None => None,
        Some(b) => Some(fastllm_store::BillingMode::from_name(b).ok_or_else(|| {
            AdminError::BadRequest(format!("billing must be prepaid or postpaid, not `{b}`"))
        })?),
    };
    let update = fastllm_store::AccountUpdate {
        name: body.name.clone(),
        enabled: body.enabled,
        billing: billing_mode,
        quota: body.quota,
        period_quota: body.period_quota.map(|p| p.map(PeriodQuota::to_store)),
        alert_at: body.alert_at,
        remark: body.remark.clone(),
        rpm_limit: body.rpm_limit,
        tpm_limit: body.tpm_limit,
        member_limit: body.member_limit,
    };
    let changes_settings = !update.is_empty();
    let upgrade = match body.kind.as_deref() {
        None => false,
        Some("team") => true,
        Some("personal") => {
            return Err(AdminError::BadRequest(
                "a team cannot become a personal account".into(),
            ));
        }
        Some(k) => {
            return Err(AdminError::BadRequest(format!(
                "kind must be personal or team, not `{k}`"
            )));
        }
    };
    if !changes_settings
        && body.add_balance.is_none()
        && body.groups.is_none()
        && body.tags.is_none()
        && body.org_id.is_none()
        && !upgrade
    {
        return Err(AdminError::BadRequest("nothing to update".into()));
    }
    // Charges not yet written would be lost by a balance computed from a
    // stale row: settle first, so the change applies to the real balance.
    st.settle_billing().await.map_err(AdminError::internal)?;
    let before = get_user(&st, id).await?;
    let billing = st.accounts();
    // Tags first: they are checked, and a refusal changes nothing.
    if let Some(tags) = body.tags {
        st.tags()
            .set(
                fastllm_store::Tagged::Account,
                id,
                tags.into_iter().map(super::reports::TagView::pair),
            )
            .await
            .map_err(store_error)?;
    }
    if changes_settings {
        billing
            .update_account(id, &update)
            .await
            .map_err(store_error)?;
    }
    if upgrade && before.kind != "team" {
        billing.upgrade_to_team(id).await.map_err(store_error)?;
    }
    if let Some(org) = body.org_id {
        st.orgs().set_team_org(id, org).await.map_err(store_error)?;
        // A team leaving an organization leaves its projects, whose API
        // keys stop at once.
        st.reload_api_keys().await.map_err(AdminError::internal)?;
    }
    if let Some(delta) = body.add_balance {
        billing
            .adjust_balance(id, delta)
            .await
            .map_err(store_error)?;
    }
    // An account's rate limits live in the API key snapshot.
    let reload_api_keys = update.rpm_limit.is_some() || update.tpm_limit.is_some();
    if let Some(mut groups) = body.groups {
        groups.sort_unstable();
        groups.dedup();
        let unbound = billing
            .set_account_groups(id, &groups)
            .await
            .map_err(store_error)?;
        if !unbound.is_empty() {
            tracing::info!(account = id, api_keys = ?unbound, "groups taken from an account's API keys");
        }
        // API keys' groups changed with it.
        st.reload_api_keys().await.map_err(AdminError::internal)?;
    } else if reload_api_keys {
        st.reload_api_keys().await.map_err(AdminError::internal)?;
    }
    super::reload_billing(&st).await?;
    let view = get_user(&st, id).await?;
    let action = if upgrade && before.kind != "team" {
        "user.upgrade"
    } else if body.add_balance.is_some() && !changes_settings {
        "user.balance"
    } else {
        "user.update"
    };
    audit(
        &st,
        &who,
        action,
        "user",
        Some(id),
        audit_user(&before),
        audit_user(&view),
    )
    .await;
    Ok(Json(view))
}

/// `GET /api/admin/users/{id}/history?before=&limit=`: the account's
/// audit entries. Platform owners only: they name the staff who made each
/// change and where from.
pub(super) async fn user_history(
    who: Admin,
    State(st): State<Arc<AppState>>,
    Path(id): Path<i64>,
    q: axum::extract::RawQuery,
) -> Result<Json<Vec<super::logs::AuditEntryView>>, AdminError> {
    who.require_owner()?;
    Ok(Json(
        super::logs::account_history(&st, id, q.0.as_deref(), false).await?,
    ))
}

pub(super) async fn delete_user(
    who: Admin,
    State(st): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> Result<StatusCode, AdminError> {
    st.settle_billing().await.map_err(AdminError::internal)?;
    let before = get_user(&st, id).await?;
    st.accounts().delete_user(id).await.map_err(store_error)?;
    super::reload_billing(&st).await?;
    // Its API keys lost their owner, and the owner's rate limits with it.
    st.reload_api_keys().await.map_err(AdminError::internal)?;
    audit(
        &st,
        &who,
        "user.delete",
        "user",
        Some(id),
        audit_user(&before),
        None,
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}
