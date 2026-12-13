//! Hourly request usage counters for local writes and independent log delivery.

macro_rules! write_hourly_deltas {
    ($db:ty, $conn:expr, $dialect:expr, $rows:expr) => {{
        for ((hour, model, user), delta) in $crate::request_logs::hourly_deltas($rows) {
            let mut query = sqlx::QueryBuilder::<$db>::new(
                "INSERT INTO hourly_usage
                    (hour, model, user_id, requests, failed, input_tokens, output_tokens,
                     other_tokens, cost) ",
            );
            query.push_values([()], |mut row, ()| {
                row.push_bind(hour)
                    .push_bind(model)
                    .push_bind(user)
                    .push_bind(delta.requests)
                    .push_bind(delta.failed)
                    .push_bind(delta.input)
                    .push_bind(delta.output)
                    .push_bind(delta.other)
                    .push_bind(delta.cost);
            });
            let incoming = if matches!($dialect, $crate::query::Dialect::Mysql) {
                query.push(" AS incoming ON DUPLICATE KEY UPDATE ");
                "incoming."
            } else {
                query.push(" ON CONFLICT (hour, model, user_id) DO UPDATE SET ");
                "excluded."
            };
            let mut assignments = query.separated(", ");
            for column in [
                "requests",
                "failed",
                "input_tokens",
                "output_tokens",
                "other_tokens",
                "cost",
            ] {
                assignments
                    .push(column)
                    .push_unseparated(" = hourly_usage.")
                    .push_unseparated(column)
                    .push_unseparated(" + ")
                    .push_unseparated(incoming)
                    .push_unseparated(column);
            }
            query.build().execute($conn).await?;
        }
    }};
}
pub(crate) use write_hourly_deltas;

macro_rules! reverse_hourly_deltas {
    ($db:ty, $conn:expr, $previous:expr) => {{
        for ((hour, model, user), delta) in
            $crate::request_logs::hourly_deltas(std::slice::from_ref($previous))
        {
            let mut query =
                sqlx::QueryBuilder::<$db>::new("UPDATE hourly_usage SET requests = requests - ");
            let result = query
                .push_bind(delta.requests)
                .push(", failed = failed - ")
                .push_bind(delta.failed)
                .push(", input_tokens = input_tokens - ")
                .push_bind(delta.input)
                .push(", output_tokens = output_tokens - ")
                .push_bind(delta.output)
                .push(", other_tokens = other_tokens - ")
                .push_bind(delta.other)
                .push(", cost = cost - ")
                .push_bind(delta.cost)
                .push(" WHERE hour = ")
                .push_bind(hour)
                .push(" AND model = ")
                .push_bind(model)
                .push(" AND user_id = ")
                .push_bind(user)
                .build()
                .execute($conn)
                .await?;
            if result.rows_affected() != 1 {
                return Err($crate::StoreError::Invalid(
                    "missing hourly rollup for recovered request log".into(),
                ));
            }
        }
    }};
}
pub(super) use reverse_hourly_deltas;

// A local reconciliation only contributed one failed request. Its rollup
// coordinates remain available after the physical placeholder has expired.
macro_rules! reverse_local_placeholder {
    ($db:ty, $conn:expr, $hour:expr, $model:expr, $user:expr) => {{
        sqlx::QueryBuilder::<$db>::new(
            "UPDATE hourly_usage SET requests = requests - 1, failed = failed - 1 WHERE hour = ",
        )
        .push_bind($hour)
        .push(" AND model = ")
        .push_bind($model)
        .push(" AND user_id = ")
        .push_bind($user)
        .push(" AND requests > 0 AND failed > 0")
        .build()
        .execute($conn)
        .await?
        .rows_affected()
    }};
}
pub(crate) use reverse_local_placeholder;
