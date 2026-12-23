//! Shared serialization of accounts, quotas and prices for request admission.

use std::collections::HashMap;

use fastllm_core::ledger::ProjectState;
use sqlx::{FromRow, SqliteConnection};

use super::{
    AccountState, ApiKeyState, BillingMode, BillingSnapshot, MemberState, Period, Quota, StoreError,
};

pub(crate) type Request<'a> = (fastllm_core::reservation::Payer, &'a str, &'a [i64]);

#[derive(FromRow)]
pub(crate) struct QuotaRow {
    total: Option<i64>,
    spent: i64,
    period: Option<String>,
    period_quota: Option<i64>,
    period_spent: i64,
    period_start: i64,
}

impl From<QuotaRow> for Quota {
    fn from(row: QuotaRow) -> Self {
        Self {
            total: row.total,
            spent: row.spent,
            period: row
                .period
                .as_deref()
                .and_then(Period::from_name)
                .zip(row.period_quota),
            period_spent: row.period_spent,
            period_start: row.period_start,
        }
    }
}

#[derive(FromRow)]
pub(crate) struct AccountRow {
    id: i64,
    enabled: bool,
    org_id: Option<i64>,
    billing: String,
    balance: i64,
    #[sqlx(flatten)]
    quota: QuotaRow,
}

#[derive(FromRow)]
pub(crate) struct OwnerRow {
    id: i64,
    enabled: bool,
    #[sqlx(flatten)]
    quota: QuotaRow,
}

#[derive(FromRow)]
pub(crate) struct KeyRow {
    id: i64,
    user_id: i64,
    member_id: Option<i64>,
    project_id: Option<i64>,
    #[sqlx(flatten)]
    quota: QuotaRow,
}

pub(crate) struct SnapshotRows {
    pub(crate) accounts: Vec<AccountRow>,
    pub(crate) members: Vec<OwnerRow>,
    pub(crate) api_keys: Vec<KeyRow>,
    pub(crate) projects: Vec<OwnerRow>,
    pub(crate) teams: Vec<(i64, i64)>,
    pub(crate) group_ratios: Vec<(i64, i64)>,
    pub(crate) account_ratios: Vec<(i64, i64, i64)>,
    pub(crate) prices: Vec<crate::Price>,
}

impl From<SnapshotRows> for BillingSnapshot {
    fn from(rows: SnapshotRows) -> Self {
        let mut teams: HashMap<i64, Vec<i64>> = HashMap::new();
        for (project, account) in rows.teams {
            teams.entry(project).or_default().push(account);
        }
        Self {
            catalog_prices: HashMap::new(),
            catalog_cny_quotes: HashMap::new(),
            catalog_release_dates: HashMap::new(),
            uses_timed_credit: false,
            account_funding_held: None,
            prices: rows
                .prices
                .into_iter()
                .map(|p| (p.model.clone(), p))
                .collect(),
            accounts: rows
                .accounts
                .into_iter()
                .map(|r| {
                    (
                        r.id,
                        AccountState {
                            enabled: r.enabled,
                            org: r.org_id,
                            billing: BillingMode::from_name(&r.billing).unwrap_or_default(),
                            balance: r.balance,
                            quota: r.quota.into(),
                        },
                    )
                })
                .collect(),
            members: rows
                .members
                .into_iter()
                .map(|r| {
                    (
                        r.id,
                        MemberState {
                            enabled: r.enabled,
                            quota: r.quota.into(),
                        },
                    )
                })
                .collect(),
            api_keys: rows
                .api_keys
                .into_iter()
                .map(|r| {
                    (
                        r.id,
                        ApiKeyState {
                            account: r.user_id,
                            member: r.member_id,
                            project: r.project_id,
                            quota: r.quota.into(),
                        },
                    )
                })
                .collect(),
            projects: rows
                .projects
                .into_iter()
                .map(|r| {
                    (
                        r.id,
                        ProjectState {
                            enabled: r.enabled,
                            quota: r.quota.into(),
                            accounts: teams.remove(&r.id).unwrap_or_default(),
                        },
                    )
                })
                .collect(),
            group_ratios: rows.group_ratios.into_iter().collect(),
            account_group_ratios: rows
                .account_ratios
                .into_iter()
                .map(|(account, group, ratio)| ((account, group), ratio))
                .collect(),
        }
    }
}

// Expand for each SQLx driver so bind parameters use that driver's encoding.
// The differences are identifier quoting and how a bound JSON array becomes rows.
macro_rules! load_snapshot {
    ($db:ty, $conn:expr, $request:expr, $groups:literal, $list_before:literal, $list_after:literal) => {{
        let request: Option<$crate::billing::snapshot::Request<'_>> = $request;
        let mut accounts = sqlx::QueryBuilder::<$db>::new(
            "SELECT id, enabled, org_id, billing, balance, quota AS total,
                    spent, period, period_quota, period_spent, period_start FROM users",
        );
        let mut members = sqlx::QueryBuilder::<$db>::new(
            "SELECT m.id, m.enabled, m.quota AS total, m.spent, m.period,
                    m.period_quota, m.period_spent, m.period_start
             FROM members m JOIN users u ON u.id = m.account_id WHERE u.platform = FALSE",
        );
        let mut api_keys = sqlx::QueryBuilder::<$db>::new(
            "SELECT id, user_id, member_id, project_id, spend_limit AS total, spent, period,
                    period_quota, period_spent, period_start FROM api_keys WHERE user_id IS NOT NULL",
        );
        let mut projects = sqlx::QueryBuilder::<$db>::new(
            "SELECT id, enabled, quota AS total, spent, period, period_quota,
                    period_spent, period_start FROM projects",
        );
        let mut teams = sqlx::QueryBuilder::<$db>::new(
            "SELECT project_id, account_id FROM project_teams",
        );
        let mut group_ratios = sqlx::QueryBuilder::<$db>::new(
            concat!("SELECT id, price_ratio FROM ", $groups),
        );
        let mut account_ratios = sqlx::QueryBuilder::<$db>::new(
            "SELECT account_id, group_id, price_ratio FROM account_ratios",
        );
        if let Some((payer, _, groups)) = request {
            let groups = serde_json::json!(groups).to_string();
            accounts.push(" WHERE id = ").push_bind(payer.user);
            members.push(" AND m.id = ").push_bind(payer.member);
            api_keys.push(" AND id = ").push_bind(payer.api_key);
            projects.push(" WHERE id = ").push_bind(payer.project);
            teams.push(" WHERE project_id = ").push_bind(payer.project)
                .push(" AND account_id = ").push_bind(payer.user);
            group_ratios.push(" WHERE id IN (").push($list_before)
                .push_bind(groups.clone()).push($list_after).push(")");
            account_ratios.push(" WHERE account_id = ").push_bind(payer.user)
                .push(" AND group_id IN (").push($list_before)
                .push_bind(groups).push($list_after).push(")");
        }
        let prices = $crate::billing::prices::read_prices!($db, $conn, request.map(|(_, model, _)| model));

        let mut snapshot = BillingSnapshot::from($crate::billing::snapshot::SnapshotRows {
            accounts: accounts.build_query_as().fetch_all($conn).await?,
            members: members.build_query_as().fetch_all($conn).await?,
            api_keys: api_keys.build_query_as().fetch_all($conn).await?,
            projects: projects.build_query_as().fetch_all($conn).await?,
            teams: teams.build_query_as().fetch_all($conn).await?,
            group_ratios: group_ratios.build_query_as().fetch_all($conn).await?,
            account_ratios: account_ratios.build_query_as().fetch_all($conn).await?,
            prices,
        });
        let entries = $crate::billing::catalog::read_active_catalog!(
            $db, $conn, request.map(|(_, model, _)| model)
        ).unwrap_or_default();
        for entry in entries {
            if let Some(date) = entry.info.release_date {
                snapshot.catalog_release_dates.insert(entry.price.model.clone(), date);
            }
            if let Some(quote) = entry.info.cny_quote {
                snapshot.catalog_cny_quotes.insert(entry.price.model.clone(), quote);
            }
            snapshot.catalog_prices.insert(entry.price.model.clone(), entry.price);
        }
        snapshot
    }};
}
pub(crate) use load_snapshot;

pub(super) async fn sqlite(
    conn: &mut SqliteConnection,
    request: Option<Request<'_>>,
) -> Result<BillingSnapshot, StoreError> {
    Ok(load_snapshot!(
        sqlx::Sqlite,
        &mut *conn,
        request,
        "groups",
        "SELECT value FROM json_each(",
        ")"
    ))
}
