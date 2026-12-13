//! Durable billing report totals, independent of raw request log retention.

use std::collections::BTreeMap;

use chrono::Datelike;

use super::{HourlyDelta, Outcome, RequestLogRecord, clamp};

pub(crate) const HOUR_MS: i64 = 3_600_000;

#[derive(PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct SpendKey {
    pub(crate) hour: i64,
    pub(crate) user_id: i64,
    pub(crate) model: String,
    pub(crate) api_key_id: i64,
    pub(crate) member_id: i64,
    pub(crate) project_id: i64,
    pub(crate) org_id: i64,
}

pub(crate) fn deltas(rows: &[RequestLogRecord]) -> BTreeMap<SpendKey, HourlyDelta> {
    let mut totals = BTreeMap::<_, HourlyDelta>::new();
    for row in rows {
        let Some(user_id) = row.user_id else { continue };
        let key = SpendKey {
            hour: row.created_at.div_euclid(HOUR_MS) * 3600,
            user_id,
            model: row.model.clone(),
            api_key_id: row.api_key_id.unwrap_or(0),
            member_id: row.member_id.unwrap_or(0),
            project_id: row.project_id.unwrap_or(0),
            org_id: row.org_id.unwrap_or(0),
        };
        let total = totals.entry(key).or_default();
        total.requests += 1;
        total.failed += i64::from(row.status >= 400 || row.outcome != Outcome::Complete);
        total.cost = total.cost.saturating_add(row.cost.unwrap_or(0));
        total.input = total.input.saturating_add(clamp(row.input_tokens));
        total.output = total.output.saturating_add(clamp(row.output_tokens));
    }
    totals
}

macro_rules! write_spend_deltas {
    ($db:ty, $tx:expr, $rows:expr, $dialect:expr) => {{
        use $crate::query::Dialect;
        use $crate::request_logs::spend::deltas;

        let deltas = deltas($rows);
        let mut entries = deltas.into_iter().peekable();
        while entries.peek().is_some() {
            let mut query = sqlx::QueryBuilder::<$db>::new(
                "INSERT INTO request_spend_hourly (hour, user_id, model, api_key_id, member_id,
                    project_id, org_id, requests, failed, cost, input_tokens, output_tokens) ",
            );
            query.push_values(entries.by_ref().take(500), |mut row, (key, value)| {
                row.push_bind(key.hour)
                    .push_bind(key.user_id)
                    .push_bind(key.model)
                    .push_bind(key.api_key_id)
                    .push_bind(key.member_id)
                    .push_bind(key.project_id)
                    .push_bind(key.org_id)
                    .push_bind(value.requests)
                    .push_bind(value.failed)
                    .push_bind(value.cost)
                    .push_bind(value.input)
                    .push_bind(value.output);
            });
            let incoming = match $dialect {
                Dialect::Sqlite | Dialect::Postgres => {
                    query.push(" ON CONFLICT (hour, user_id, model, api_key_id, member_id, project_id, org_id) DO UPDATE SET ");
                    "excluded."
                }
                Dialect::Mysql => {
                    query.push(" AS incoming ON DUPLICATE KEY UPDATE ");
                    "incoming."
                }
            };
            let mut updates = query.separated(", ");
            for column in ["requests", "failed", "cost", "input_tokens", "output_tokens"] {
                updates.push(column)
                    .push_unseparated(" = request_spend_hourly.")
                    .push_unseparated(column)
                    .push_unseparated(" + ")
                    .push_unseparated(incoming)
                    .push_unseparated(column);
            }
            query.build().persistent(false).execute($tx).await?;
        }
    }};
}
pub(crate) use write_spend_deltas;

// Every accepted UTC offset is under 24 hours. Exact monthly report edges
// only need detail on the two UTC days adjacent to each month boundary.
pub(crate) fn monthly_edge(at: i64) -> bool {
    chrono::DateTime::from_timestamp_millis(at).is_some_and(|time| {
        let date = time.date_naive();
        date.day() == 1 || date.succ_opt().is_some_and(|next| next.day() == 1)
    })
}

pub(crate) fn edge_rows(
    rows: &[RequestLogRecord],
) -> impl Iterator<Item = (&RequestLogRecord, i64)> {
    rows.iter().filter_map(|row| {
        row.user_id
            .filter(|_| monthly_edge(row.created_at))
            .map(|user| (row, user))
    })
}

macro_rules! write_spend_edges {
    ($db:ty, $tx:expr, $rows:expr, $operation:expr) => {{
        let mut edges = $crate::request_logs::spend::edge_rows($rows).peekable();
        while edges.peek().is_some() {
            let mut query = sqlx::QueryBuilder::<$db>::new(
                "INSERT INTO request_spend_edges
                    (created_at, operation_id, user_id, member_id, model, project_id, org_id,
                     failed, cost, input_tokens, output_tokens) ",
            );
            query.push_values(edges.by_ref().take(500), |mut values, (row, user)| {
                values
                    .push_bind(row.created_at)
                    .push_bind($operation)
                    .push_bind(user)
                    .push_bind(row.member_id.unwrap_or(0))
                    .push_bind(&row.model)
                    .push_bind(row.project_id.unwrap_or(0))
                    .push_bind(row.org_id.unwrap_or(0))
                    .push_bind(i64::from(
                        row.status >= 400 || row.outcome != $crate::Outcome::Complete,
                    ))
                    .push_bind(row.cost.unwrap_or(0))
                    .push_bind($crate::request_logs::clamp(row.input_tokens))
                    .push_bind($crate::request_logs::clamp(row.output_tokens));
            });
            query.build().persistent(false).execute($tx).await?;
        }
    }};
}
pub(crate) use write_spend_edges;

// Call before deleting the reconciliation row. It carries the contribution
// key even after the placeholder's raw log has been pruned.
macro_rules! remove_spend_placeholder {
    ($tx:expr, $operation:expr) => {{
        let mut query = sqlx::QueryBuilder::new(
            "UPDATE request_spend_hourly SET requests = requests - 1, failed = failed - 1
             WHERE (hour, user_id, model, api_key_id, member_id, project_id, org_id) = (
                 SELECT hour, user_id, model, spend_api_key_id, spend_member_id,
                        spend_project_id, spend_org_id
                 FROM relay_reconciliation WHERE operation_id = ",
        );
        query.push_bind($operation).push(")");
        query.build().execute($tx).await?;
        let mut edges =
            sqlx::QueryBuilder::new("DELETE FROM request_spend_edges WHERE operation_id = ");
        edges.push_bind($operation).build().execute($tx).await?;
    }};
}
pub(crate) use remove_spend_placeholder;
