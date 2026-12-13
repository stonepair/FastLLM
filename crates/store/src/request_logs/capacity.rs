//! Delivery capacity shared by all producers and consumers of a business database.

use super::RequestLogOutbox;
use super::outbox::LogDelivery;
use crate::StoreError;
use crate::repository::{RepositoryPool, with_db};
use sqlx::Connection;

/// Event slots available to, and currently held by, the durable outbox.
#[derive(Debug, PartialEq, Eq, sqlx::FromRow)]
pub struct LogOutboxCapacity {
    pub slot_limit: i64,
    pub slots_used: i64,
}

impl RequestLogOutbox {
    /// Reads the shared limit and the sum of pending events and future reservations.
    ///
    /// # Errors
    /// Returns an error if the database cannot be read.
    pub async fn capacity(&self) -> Result<LogOutboxCapacity, StoreError> {
        with_db!(&self.pool, |_Db, conn, _dialect| {
            Ok(sqlx::query_as(
                "SELECT slot_limit, slots_used FROM request_log_outbox_capacity WHERE singleton = 1",
            )
            .fetch_one(&mut *conn)
            .await?)
        })
    }

    /// Sets the shared limit. Lowering it below current usage pauses new admissions.
    ///
    /// # Errors
    /// Returns an error for a limit below two or a failed database write.
    pub async fn set_capacity(&self, limit: i64) -> Result<(), StoreError> {
        if limit < 2 {
            return Err(StoreError::Invalid(
                "request log outbox capacity must be at least two slots".into(),
            ));
        }
        with_db!(&self.pool, |Db, conn, _dialect| {
            sqlx::QueryBuilder::<Db>::new("UPDATE request_log_outbox_capacity SET slot_limit = ")
                .push_bind(limit)
                .push(" WHERE singleton = 1")
                .build()
                .execute(&mut *conn)
                .await?;
            Ok(())
        })
    }
}

// Use one conditional update per admission and one net adjustment at the
// end of each settlement/recovery transaction. A lock on the counter never
// spans billing reads, row routing or a target database write.
macro_rules! adjust_log_capacity {
    ($db:ty, $conn:expr, $delta:expr, $enforce_limit:expr) => {{
        let delta: i64 = $delta;
        if delta != 0 {
            let mut update = sqlx::QueryBuilder::<$db>::new(
                "UPDATE request_log_outbox_capacity SET slots_used = slots_used + ",
            );
            update.push_bind(delta).push(" WHERE singleton = 1");
            if $enforce_limit && delta > 0 {
                update
                    .push(" AND slots_used <= slot_limit - ")
                    .push_bind(delta);
            }
            if update.build().execute($conn).await?.rows_affected() == 0 {
                return Err($crate::StoreError::RequestLogCapacity);
            }
        }
    }};
}
pub(crate) use adjust_log_capacity;

macro_rules! insert_log_reservation {
    ($db:ty, $conn:expr, $id:expr, $slots:expr) => {{
        sqlx::QueryBuilder::<$db>::new(
            "INSERT INTO request_log_outbox_reservations (operation_id, slots) ",
        )
        .push_values([()], |mut values, ()| {
            values.push_bind($id).push_bind($slots);
        })
        .build()
        .execute($conn)
        .await?;
    }};
}
pub(crate) use insert_log_reservation;

macro_rules! reserve_log_capacity {
    ($db:ty, $conn:expr, $id:expr) => {{
        $crate::request_logs::capacity::insert_log_reservation!($db, $conn, $id, 2_i64);
        $crate::request_logs::capacity::adjust_log_capacity!($db, $conn, 2, true);
    }};
}
pub(crate) use reserve_log_capacity;

// Close both reservations on a direct settlement, or just the final
// reservation once hold recovery has used the first one.
macro_rules! take_log_reservation {
    ($db:ty, $conn:expr, $id:expr) => {{
        let mut delete = sqlx::QueryBuilder::<$db>::new(
            "DELETE FROM request_log_outbox_reservations WHERE operation_id = ",
        );
        delete.push_bind($id).push(" AND slots = 2");
        if delete.build().execute($conn).await?.rows_affected() == 1 {
            2_i64
        } else {
            let remaining = sqlx::QueryBuilder::<$db>::new(
                "DELETE FROM request_log_outbox_reservations WHERE operation_id = ",
            )
            .push_bind($id)
            .build()
            .execute($conn)
            .await?;
            i64::from(remaining.rows_affected() == 1)
        }
    }};
}
pub(crate) use take_log_reservation;

#[derive(Default)]
pub(crate) struct SettlementCapacity {
    pub regular: i64,
    pub legacy: i64,
}

impl SettlementCapacity {
    pub(crate) fn settled(&mut self, reserved: i64, local_recovery: bool) {
        if local_recovery && reserved == 0 {
            // This operation was admitted before outbox capacity existed.
            // Consume its reconciliation record and let it settle even if full.
            self.legacy += 1;
        } else {
            self.regular += 1 - reserved;
        }
    }
}

macro_rules! recovery_log_capacity {
    ($db:ty, $conn:expr, $id:expr, $enqueued:expr) => {{
        let updated = sqlx::QueryBuilder::<$db>::new(
            "UPDATE request_log_outbox_reservations SET slots = 1 WHERE operation_id = ",
        )
        .push_bind($id)
        .push(" AND slots = 2")
        .build()
        .execute($conn)
        .await?;
        let enqueued = i64::from($enqueued);
        if updated.rows_affected() == 1 {
            enqueued - 1
        } else {
            // Holds first admitted by an older version still need to recover.
            $crate::request_logs::capacity::insert_log_reservation!($db, $conn, $id, 1_i64);
            enqueued + 1
        }
    }};
}
pub(crate) use recovery_log_capacity;

pub(crate) async fn abandon_billing_hold(
    pool: &RepositoryPool,
    id: &str,
    delivery: LogDelivery,
) -> Result<(), StoreError> {
    with_db!(pool, |Db, conn, _dialect| {
        let mut delete = sqlx::QueryBuilder::<Db>::new("DELETE FROM billing_holds WHERE id = ");
        delete.push_bind(id).push(" AND upstream_attempt IS NULL");
        if matches!(delivery, LogDelivery::Outbox) {
            let mut tx = conn.begin().await?;
            if delete.build().execute(&mut *tx).await?.rows_affected() == 1 {
                let reserved = take_log_reservation!(Db, &mut *tx, id);
                adjust_log_capacity!(Db, &mut *tx, -reserved, false);
            }
            tx.commit().await?;
        } else {
            delete.build().execute(&mut *conn).await?;
        }
        Ok(())
    })
}
