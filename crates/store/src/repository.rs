//! Typed connection dispatch for repositories implemented on every backend.

use std::sync::Arc;

use sqlx::{MySqlPool, PgPool, SqlitePool};

use crate::pool::PoolMonitor;

#[derive(Debug, Clone)]
pub(crate) enum RepositoryPool {
    Sqlite(SqlitePool, Arc<PoolMonitor>),
    Postgres(PgPool, Arc<PoolMonitor>),
    Mysql(MySqlPool, Arc<PoolMonitor>),
}

macro_rules! with_db {
    ($pool:expr, |$db:ident, $conn:ident, $dialect:ident| $body:block) => {{
        match $pool {
            $crate::repository::RepositoryPool::Sqlite(pool, monitor) => {
                type $db = sqlx::Sqlite;
                let mut $conn = monitor.acquire(pool).await?;
                let $dialect = $crate::query::Dialect::Sqlite;
                $body
            }
            $crate::repository::RepositoryPool::Postgres(pool, monitor) => {
                type $db = sqlx::Postgres;
                let mut $conn = monitor.acquire(pool).await?;
                let $dialect = $crate::query::Dialect::Postgres;
                $body
            }
            $crate::repository::RepositoryPool::Mysql(pool, monitor) => {
                type $db = sqlx::MySql;
                let mut $conn = monitor.acquire(pool).await?;
                let $dialect = $crate::query::Dialect::Mysql;
                $body
            }
        }
    }};
}
pub(crate) use with_db;

// SQLite serializes writers at BEGIN. The network drivers lock individual
// rows and use READ COMMITTED to see changes from a writer we waited for.
macro_rules! write_tx {
    ($conn:ident, $dialect:ident) => {{
        if matches!($dialect, $crate::query::Dialect::Mysql) {
            sqlx::query("SET TRANSACTION ISOLATION LEVEL READ COMMITTED")
                .execute(&mut *$conn)
                .await?;
        }
        $conn.begin_with($dialect.write_begin()).await?
    }};
}
pub(crate) use write_tx;

// Read related tables from the same snapshot even when another replica is writing.
macro_rules! read_tx {
    ($conn:ident, $dialect:ident) => {{
        if matches!($dialect, $crate::query::Dialect::Mysql) {
            sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
                .execute(&mut *$conn)
                .await?;
        }
        $conn.begin_with($dialect.read_begin()).await?
    }};
}
pub(crate) use read_tx;

macro_rules! database_seconds {
    ($db:ty, $conn:expr, $dialect:expr) => {{
        let mut query = sqlx::QueryBuilder::<$db>::new("SELECT ");
        query.push($dialect.unix_seconds());
        query.build_query_scalar::<i64>().fetch_one($conn).await?
    }};
}
pub(crate) use database_seconds;

// Both counters are updated on the transaction's connection. MySQL lacks
// UPDATE RETURNING, so read the value while still holding the update lock.
macro_rules! allocate_collaboration_id {
    ($db:ty, $conn:ident, $dialect:expr, $kind:literal) => {{
        let update = concat!(
            "UPDATE collaboration_ids SET last_id = last_id + 1 WHERE kind = '",
            $kind,
            "'",
        );
        if matches!($dialect, $crate::query::Dialect::Mysql) {
            sqlx::query(update).execute(&mut *$conn).await?;
            sqlx::query_scalar(concat!(
                "SELECT last_id FROM collaboration_ids WHERE kind = '",
                $kind,
                "'",
            ))
            .fetch_one(&mut *$conn)
            .await?
        } else {
            sqlx::QueryBuilder::<$db>::new(update)
                .push(" RETURNING last_id")
                .build_query_scalar()
                .fetch_one(&mut *$conn)
                .await?
        }
    }};
}
pub(crate) use allocate_collaboration_id;
