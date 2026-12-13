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
