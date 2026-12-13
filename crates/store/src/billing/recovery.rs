//! Shared processing for expired holds selected and removed in a transaction.

#[derive(sqlx::FromRow)]
pub(crate) struct ExpiredHold {
    pub(crate) id: String,
    pub(crate) account_id: i64,
    pub(crate) member_id: Option<i64>,
    pub(crate) project_id: Option<i64>,
    pub(crate) api_key_id: Option<i64>,
    pub(crate) amount: Option<i64>,
    pub(crate) expires_at: i64,
    pub(crate) upstream_attempt: Option<String>,
}

macro_rules! recover_holds {
    ($db:ty, $tx:ident, $expired:ident, $dialect:expr, $first_id:expr, $delivery:ident, |$id:ident, $row:ident, $reserved:ident| $write_log:block) => {{
        use $crate::billing::dispatch_record::{DecodeError, decode};
        use $crate::request_logs::capacity::{
            adjust_log_capacity, recovery_log_capacity, take_log_reservation,
        };
        use $crate::request_logs::outbox::LogDelivery;

        let mut recovered = 0;
        let mut capacity_delta = 0;
        let mut quarantined = Vec::new();
        for hold in $expired {
            let Some(evidence) = hold.upstream_attempt else {
                if matches!($delivery, LogDelivery::Outbox) {
                    capacity_delta -= take_log_reservation!($db, &mut *$tx, &hold.id);
                }
                continue;
            };
            let $id = &hold.id;
            let $row = match decode(&evidence) {
                Ok(row) => row,
                Err(DecodeError::Unsupported(version)) => {
                    return Err($crate::StoreError::Invalid(format!(
                        "unsupported reconciliation record version {version} for {}",
                        hold.id
                    )));
                }
                Err(DecodeError::Malformed(error)) => {
                    let diagnostic = format!(
                        "{:?} at line {} column {}",
                        error.classify(),
                        error.line(),
                        error.column()
                    );
                    let mut archive = sqlx::QueryBuilder::new(
                        "INSERT INTO relay_reconciliation_quarantine
                         (operation_id, account_id, member_id, project_id, api_key_id, amount,
                          expires_at, upstream_attempt, decode_error, quarantined_at) ",
                    );
                    archive.push("VALUES (");
                    archive
                        .separated(", ")
                        .push_bind($id)
                        .push_bind(hold.account_id)
                        .push_bind(hold.member_id)
                        .push_bind(hold.project_id)
                        .push_bind(hold.api_key_id)
                        .push_bind(hold.amount)
                        .push_bind(hold.expires_at)
                        .push_bind(evidence)
                        .push_bind(diagnostic)
                        .push($dialect.unix_seconds())
                        .push_unseparated(")");
                    archive.build().execute(&mut *$tx).await?;
                    if matches!($delivery, LogDelivery::Outbox) {
                        capacity_delta += recovery_log_capacity!($db, &mut *$tx, $id, false);
                    }
                    quarantined.push((hold.id, hold.account_id));
                    continue;
                }
            };
            let mut reconcile = sqlx::QueryBuilder::new(
                "INSERT INTO relay_reconciliation (operation_id, hour, model, user_id, recovered_at,
                    spend_api_key_id, spend_member_id, spend_project_id, spend_org_id) ",
            );
            reconcile.push("VALUES (");
            reconcile
                .separated(", ")
                .push_bind($id)
                .push_bind($row.created_at.div_euclid(3_600_000) * 3600)
                .push_bind(&$row.model)
                .push_bind($row.user_id.unwrap_or(0))
                .push($dialect.unix_seconds())
                .push_bind($row.api_key_id.unwrap_or(0))
                .push_bind($row.member_id.unwrap_or(0))
                .push_bind($row.project_id.unwrap_or(0))
                .push_bind($row.org_id.unwrap_or(0))
                .push_unseparated(")");
            reconcile.build().execute(&mut *$tx).await?;
            let $reserved = $crate::request_logs::routing::reserved_id($first_id, recovered)?;
            $write_log
            if matches!($delivery, LogDelivery::Outbox) {
                capacity_delta += recovery_log_capacity!($db, &mut *$tx, $id, true);
            }
            recovered += 1;
        }
        adjust_log_capacity!($db, &mut *$tx, capacity_delta, false);
        $tx.commit().await?;
        for (operation_id, account_id) in quarantined {
            tracing::warn!(
                %operation_id,
                account_id,
                "quarantined unreadable billing dispatch evidence"
            );
        }
        Ok(recovered as u64)
    }};
}

pub(crate) use recover_holds;

#[derive(Default)]
pub(crate) struct RemovedRecovery {
    pub log_id: Option<i64>,
    pub local: bool,
}

macro_rules! remove_source_recovery {
    ($db:ty, $conn:expr, $dialect:ident, $id:expr) => {{
        let recovered: Option<(i64, String, i64, Option<i64>)> = sqlx::QueryBuilder::<$db>::new(
            "SELECT hour, model, user_id, outbox_log_id FROM relay_reconciliation WHERE operation_id = ",
        )
        .push_bind($id)
        .push($dialect.for_update())
        .build_query_as()
        .fetch_optional($conn)
        .await?;
        if let Some((hour, model, user, event_log_id)) = recovered {
            let local = event_log_id.is_none();
            let log_id = if local {
                let id = $crate::request_logs::routing::remove_recovered_log_row!(
                    $db, $conn, $dialect, $id, hour
                );
                $crate::request_logs::reverse_local_placeholder!($db, $conn, hour, &model, user);
                id
            } else {
                event_log_id
            };
            $crate::request_logs::remove_spend_placeholder!($conn, $id);
            sqlx::QueryBuilder::<$db>::new("DELETE FROM relay_reconciliation WHERE operation_id = ")
                .push_bind($id)
                .build().execute($conn).await?;
            $crate::billing::recovery::RemovedRecovery { log_id, local }
        } else {
            $crate::billing::recovery::RemovedRecovery::default()
        }
    }};
}
pub(crate) use remove_source_recovery;
