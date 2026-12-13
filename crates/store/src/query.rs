//! SQL fragments with equivalent behavior across the three storage drivers.

use sqlx::{Database, Encode, QueryBuilder, Type};

#[derive(Debug, Clone, Copy)]
pub(crate) enum Dialect {
    Sqlite,
    Postgres,
    Mysql,
}

impl Dialect {
    pub(crate) fn unix_seconds(self) -> &'static str {
        match self {
            Self::Sqlite => "unixepoch()",
            Self::Postgres => "floor(extract(epoch FROM clock_timestamp()))::bigint",
            Self::Mysql => "UNIX_TIMESTAMP()",
        }
    }

    pub(crate) fn write_begin(self) -> &'static str {
        match self {
            Self::Sqlite => "BEGIN IMMEDIATE",
            Self::Postgres => "BEGIN ISOLATION LEVEL READ COMMITTED",
            Self::Mysql => "START TRANSACTION",
        }
    }

    pub(crate) fn nullable_eq(self) -> &'static str {
        match self {
            Self::Sqlite => " IS ",
            Self::Postgres => " IS NOT DISTINCT FROM ",
            Self::Mysql => " <=> ",
        }
    }

    pub(crate) fn groups_table(self) -> &'static str {
        match self {
            Self::Sqlite => "groups",
            Self::Postgres => "\"groups\"",
            Self::Mysql => "`groups`",
        }
    }

    pub(crate) fn read_begin(self) -> &'static str {
        match self {
            Self::Sqlite => "BEGIN",
            Self::Postgres => "BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY",
            Self::Mysql => "START TRANSACTION WITH CONSISTENT SNAPSHOT, READ ONLY",
        }
    }

    pub(crate) fn for_update(self) -> &'static str {
        match self {
            Self::Sqlite => "",
            Self::Postgres | Self::Mysql => " FOR UPDATE",
        }
    }

    pub(crate) fn audit_values(self) -> (&'static str, &'static str) {
        match self {
            Self::Sqlite | Self::Postgres => ("\"before\"", "\"after\""),
            Self::Mysql => ("`before`", "`after`"),
        }
    }

    pub(crate) fn setting_key(self) -> &'static str {
        match self {
            Self::Sqlite | Self::Postgres => "key",
            Self::Mysql => "`key`",
        }
    }

    pub(crate) fn text_type(self) -> &'static str {
        match self {
            Self::Sqlite | Self::Postgres => "TEXT",
            Self::Mysql => "CHAR",
        }
    }

    /// Binds an array once, even when filtering by a long list.
    pub(crate) fn push_json_list<DB: Database>(
        self,
        query: &mut QueryBuilder<DB>,
        values: String,
        numeric: bool,
    ) where
        for<'a> String: Encode<'a, DB> + Type<DB>,
    {
        match (self, numeric) {
            (Self::Postgres, true) => {
                query
                    .push("SELECT value::bigint FROM json_array_elements_text(CAST(")
                    .push_bind(values)
                    .push(" AS json))");
            }
            (Self::Postgres, false) => {
                query
                    .push("SELECT value FROM json_array_elements_text(CAST(")
                    .push_bind(values)
                    .push(" AS json))");
            }
            (Self::Mysql, true) => {
                query
                    .push("SELECT jt.value FROM JSON_TABLE(")
                    .push_bind(values)
                    .push(", '$[*]' COLUMNS(value BIGINT PATH '$')) AS jt");
            }
            (Self::Mysql, false) => {
                query
                    .push("SELECT jt.value COLLATE utf8mb4_0900_bin FROM JSON_TABLE(")
                    .push_bind(values)
                    .push(", '$[*]' COLUMNS(value LONGTEXT CHARACTER SET utf8mb4 PATH '$')) AS jt");
            }
            (Self::Sqlite, _) => {
                query
                    .push("SELECT value FROM json_each(")
                    .push_bind(values)
                    .push(")");
            }
        }
    }
}

/// Escapes a literal substring for a bound LIKE pattern using `!` as the
/// escape character on all three drivers.
pub(crate) fn contains_pattern(value: &str) -> String {
    format!(
        "%{}%",
        value
            .trim()
            .replace('!', "!!")
            .replace('%', "!%")
            .replace('_', "!_")
    )
}

pub(crate) fn push_contains<DB: Database>(
    query: &mut QueryBuilder<DB>,
    column: &'static str,
    pattern: &str,
) where
    for<'a> &'a str: Encode<'a, DB> + Type<DB>,
{
    query
        .push("LOWER(")
        .push(column)
        .push(") LIKE LOWER(")
        .push_bind(pattern)
        .push(") ESCAPE '!'");
}
