//! Read embedded migration archives without changing the SQLx migration history.

use std::io;

use sqlx::SqlSafeStr;
use sqlx::migrate::{MigrateError, Migration, MigrationType, Migrator};

const HEADER: &str = "-- fastllm-migration: ";
const SEPARATOR: &str = "\n-- fastllm-migration: ";

pub(crate) enum MigrationSet {
    Sqlite,
    Postgres,
    Mysql,
}

impl MigrationSet {
    pub(crate) fn migrator(self) -> Result<Migrator, MigrateError> {
        let (backend, archive) = match self {
            Self::Sqlite => (
                "SQLite",
                include_str!("../migrations/sqlite/migrations.sql"),
            ),
            Self::Postgres => (
                "PostgreSQL",
                include_str!("../migrations/postgres/migrations.sql"),
            ),
            Self::Mysql => ("MySQL", include_str!("../migrations/mysql/migrations.sql")),
        };

        let invalid = |message| {
            MigrateError::Source(Box::new(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("{backend} migration archive: {message}"),
            )))
        };
        let archive = archive
            .strip_prefix(HEADER)
            .ok_or_else(|| invalid("missing first migration header".to_owned()))?;

        let mut migrations = Vec::new();
        let mut previous = 0;
        for entry in archive.split(SEPARATOR) {
            let (filename, sql) = entry
                .split_once('\n')
                .ok_or_else(|| invalid(format!("missing SQL for {entry:?}")))?;
            let (version, description) = filename
                .strip_suffix(".sql")
                .and_then(|name| name.split_once('_'))
                .and_then(|(version, description)| {
                    Some((version.parse::<i64>().ok()?, description))
                })
                .ok_or_else(|| invalid(format!("invalid migration filename {filename:?}")))?;
            if version <= previous || description.is_empty() || sql.trim().is_empty() {
                return Err(invalid(format!(
                    "invalid or unordered migration {filename:?}"
                )));
            }

            // SQLx hashes the original SQL bytes and checks the first line for
            // its no-transaction directive. Archive headers are outside that SQL.
            migrations.push(Migration::new(
                version,
                description.replace('_', " ").into(),
                MigrationType::Simple,
                sql.into_sql_str(),
                sql.starts_with("-- no-transaction"),
            ));
            previous = version;
        }

        Ok(Migrator::with_migrations(migrations))
    }
}

// Weekly log tables are physical copies rather than partitions. Upgrade every
// registered table as well as the base table, and retry safely after a crash.
macro_rules! upgrade_log_segments {
    ($name:ident, $conn:ty, $query:expr) => {
        pub(crate) async fn $name(conn: &mut $conn) -> Result<(), crate::StoreError> {
            let tables: Vec<String> = sqlx::query_scalar("SELECT table_name FROM log_segments")
                .fetch_all(&mut *conn)
                .await?;
            for table in tables {
                let Some(suffix) = table.strip_prefix("request_logs_") else {
                    return Err(crate::StoreError::Invalid(
                        "invalid log segment table".into(),
                    ));
                };
                if suffix.len() != 8 || !suffix.bytes().all(|c| c.is_ascii_digit()) {
                    return Err(crate::StoreError::Invalid(
                        "invalid log segment table".into(),
                    ));
                }
                for column in [
                    "web_fetches",
                    "client_web_fetches",
                    "client_agent",
                    "original_charge",
                    "approval_id",
                    "route_groups",
                    "route_trace",
                ] {
                    let exists: i64 = sqlx::query_scalar($query)
                        .bind(&table)
                        .bind(column)
                        .fetch_one(&mut *conn)
                        .await?;
                    if exists == 0 {
                        let kind = if matches!(
                            column,
                            "client_agent"
                                | "original_charge"
                                | "approval_id"
                                | "route_groups"
                                | "route_trace"
                        ) {
                            "TEXT"
                        } else {
                            "BIGINT NOT NULL DEFAULT 0"
                        };
                        let sql = format!("ALTER TABLE {table} ADD COLUMN {column} {kind}");
                        sqlx::query(sqlx::AssertSqlSafe(sql))
                            .execute(&mut *conn)
                            .await?;
                    }
                }
            }
            Ok(())
        }
    };
}
upgrade_log_segments!(
    upgrade_sqlite_log_segments,
    sqlx::SqliteConnection,
    "SELECT count(*) FROM pragma_table_info(?) WHERE name = ?"
);
upgrade_log_segments!(
    upgrade_postgres_log_segments,
    sqlx::PgConnection,
    "SELECT count(*) FROM information_schema.columns WHERE table_schema = current_schema() AND table_name = $1 AND column_name = $2"
);
upgrade_log_segments!(
    upgrade_mysql_log_segments,
    sqlx::MySqlConnection,
    "SELECT count(*) FROM information_schema.columns WHERE table_schema = database() AND table_name = ? AND column_name = ?"
);

#[cfg(test)]
mod log_upgrade_tests {
    use super::*;
    use sqlx::Connection;

    #[tokio::test]
    async fn upgrades_existing_weekly_logs_and_preserves_rows() {
        let mut conn = sqlx::SqliteConnection::connect("sqlite::memory:")
            .await
            .unwrap();
        let mut old = MigrationSet::Sqlite.migrator().unwrap();
        old.migrations = old
            .migrations
            .iter()
            .filter(|m| m.version < 90)
            .cloned()
            .collect();
        old.run(&mut conn).await.unwrap();
        sqlx::query("CREATE TABLE request_logs_20261221 AS SELECT * FROM request_logs WHERE 1=0")
            .execute(&mut conn)
            .await
            .unwrap();
        sqlx::query("INSERT INTO log_segments (starts_at, ends_at, table_name) VALUES (0, 604800000, 'request_logs_20261221')").execute(&mut conn).await.unwrap();
        MigrationSet::Sqlite
            .migrator()
            .unwrap()
            .run(&mut conn)
            .await
            .unwrap();
        upgrade_sqlite_log_segments(&mut conn).await.unwrap();
        upgrade_sqlite_log_segments(&mut conn).await.unwrap();
        for table in ["request_logs", "request_logs_20261221"] {
            for column in [
                "web_fetches",
                "client_web_fetches",
                "client_agent",
                "original_charge",
                "approval_id",
                "route_groups",
                "route_trace",
            ] {
                let count: i64 =
                    sqlx::query_scalar("SELECT count(*) FROM pragma_table_info(?) WHERE name = ?")
                        .bind(table)
                        .bind(column)
                        .fetch_one(&mut conn)
                        .await
                        .unwrap();
                assert_eq!(count, 1);
            }
        }
    }
}
