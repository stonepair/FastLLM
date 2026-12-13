//! Audit log of administrative actions (SQLite migration 0008).
//!
//! Unlike request logs, audit entries are written synchronously with the
//! change they describe: they are rare, and an entry that could be lost
//! would defeat the purpose.

use sqlx::{Database, Encode, FromRow, QueryBuilder, Type};

use crate::error::StoreError;
use crate::query::{Dialect, contains_pattern, push_contains};
use crate::repository::{RepositoryPool, with_db};
use fastllm_core::clock::unix_millis;

/// Who performed an action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Actor {
    /// A script using the shared `FASTLLM_ADMIN_TOKEN`, which is gone.
    /// Only read from old entries; nothing new is recorded as it.
    AdminToken,
    /// The web UI; the login id prefix tells browsers apart.
    Session(String),
    /// The `fastllm` command line, run on the server.
    Cli,
    /// A member's personal access token, named.
    AccessToken(String),
    /// Nobody authenticated, e.g. a failed login.
    Anonymous,
}

impl Actor {
    fn parts(&self) -> (&'static str, Option<&str>) {
        match self {
            Self::AdminToken => ("admin_token", None),
            Self::Session(id) => ("session", Some(id)),
            Self::Cli => ("cli", None),
            Self::AccessToken(name) => ("access_token", Some(name)),
            Self::Anonymous => ("anonymous", None),
        }
    }

    fn from_parts(kind: &str, detail: Option<String>) -> Self {
        match kind {
            "admin_token" => Self::AdminToken,
            "session" => Self::Session(detail.unwrap_or_default()),
            "cli" => Self::Cli,
            "access_token" => Self::AccessToken(detail.unwrap_or_default()),
            _ => Self::Anonymous,
        }
    }
}

/// The tool an action came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Source {
    /// The web console.
    Web,
    /// The `fastllm` command line.
    Cli,
    /// A script using a personal access token.
    Api,
    /// Could not tell.
    #[default]
    Unknown,
}

impl Source {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Web => "web",
            Self::Cli => "cli",
            Self::Api => "api",
            Self::Unknown => "unknown",
        }
    }

    fn from_name(s: &str) -> Self {
        match s {
            "web" => Self::Web,
            "cli" => Self::Cli,
            "api" => Self::Api,
            _ => Self::Unknown,
        }
    }
}

/// One field an update changed.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct FieldChange {
    /// Dotted path into the snapshot, e.g. `weight` or `keys`.
    pub field: String,
    /// `null` when the field was added.
    pub from: serde_json::Value,
    /// `null` when the field was removed.
    pub to: serde_json::Value,
}

/// The top-level fields that differ between two snapshots, in field
/// order. Lists and nested objects are compared whole, so `models` shows
/// as one change with the old and new list. `ignore` names fields that
/// change on their own (timestamps) and are not worth listing.
#[must_use]
pub fn diff(
    before: &serde_json::Value,
    after: &serde_json::Value,
    ignore: &[&str],
) -> Vec<FieldChange> {
    let (Some(b), Some(a)) = (before.as_object(), after.as_object()) else {
        return Vec::new();
    };
    let mut fields: Vec<&String> = b.keys().chain(a.keys()).collect();
    fields.sort();
    fields.dedup();
    fields
        .into_iter()
        .filter(|f| !ignore.contains(&f.as_str()))
        .filter_map(|f| {
            let from = b.get(f).cloned().unwrap_or(serde_json::Value::Null);
            let to = a.get(f).cloned().unwrap_or(serde_json::Value::Null);
            (from != to).then(|| FieldChange {
                field: f.clone(),
                from,
                to,
            })
        })
        .collect()
}

/// One audited action, to record.
#[derive(Debug, Clone)]
pub struct AuditEntry {
    pub actor: Actor,
    /// The member signed in, as `(id, username)`, when there is one.
    pub member: Option<(i64, String)>,
    /// The tool it came from.
    pub source: Source,
    /// The program and machine: a User-Agent, or `user@host` for the CLI.
    pub client: Option<String>,
    pub ip: Option<String>,
    /// `<object>.<verb>`, e.g. `api_key.create`.
    pub action: &'static str,
    pub object_type: &'static str,
    pub object_id: Option<i64>,
    /// The object before the change; `None` for a create.
    pub before: Option<serde_json::Value>,
    /// The object after the change; `None` for a delete.
    pub after: Option<serde_json::Value>,
}

/// One audited action, as stored.
#[derive(Debug, Clone, PartialEq)]
pub struct AuditRecord {
    pub id: i64,
    /// Unix milliseconds.
    pub created_at: i64,
    pub actor: Actor,
    /// `(id, username)` of the member signed in, when there was one.
    pub member: Option<(i64, String)>,
    pub source: Source,
    pub client: Option<String>,
    pub ip: Option<String>,
    pub action: String,
    pub object_type: String,
    pub object_id: Option<i64>,
    pub before: Option<serde_json::Value>,
    pub after: Option<serde_json::Value>,
    /// What an update changed; empty for creates and deletes.
    pub changes: Vec<FieldChange>,
}

/// Fields of a snapshot that change without anyone editing them.
const NOT_CHANGES: [&str; 2] = ["updated_at", "created_at"];

/// Longest `client` kept; User-Agents can be long and are only for show.
const CLIENT_MAX: usize = 256;

/// Which entries [`AuditLog::list`] returns: newest first.
#[derive(Debug, Clone, Default)]
pub struct AuditQuery {
    pub before_id: Option<i64>,
    /// Any of these object types; empty for all.
    pub object_type: Vec<String>,
    pub object_id: Option<i64>,
    /// Any of these actions, e.g. `api_key.create`; empty for all.
    pub action: Vec<String>,
    /// Entries by any of these members; empty for all.
    pub member_id: Vec<i64>,
    /// Any of `web`, `cli`, `api` or `unknown`; empty for all.
    pub source: Vec<String>,
    /// Unix milliseconds, `[since, until)`.
    pub since_ms: Option<i64>,
    pub until_ms: Option<i64>,
    /// Matches the member's name, the client address or the object's id.
    pub search: Option<String>,
    /// Clamped to 1..=500.
    pub limit: u32,
}

/// How many entries share one object type, action and source, within a
/// query's time range, search and members: what the console's filters
/// can offer, and how much each would leave.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditGroup {
    pub object_type: String,
    pub action: String,
    pub source: Source,
    pub count: i64,
}

/// Someone who appears in the audit log, for picking whose entries to
/// see.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditActor {
    pub member_id: i64,
    pub name: String,
    /// Entries of theirs in the range asked about.
    pub count: i64,
}

/// A list filter as SQL takes it: a JSON array, or `NULL` for "any".
fn any_of<T: serde::Serialize>(values: &[T]) -> Option<String> {
    (!values.is_empty()).then(|| serde_json::to_string(values).unwrap_or_default())
}

/// Administrative audit history, with one API for all storage backends.
#[derive(Debug, Clone)]
pub struct AuditLog {
    pool: RepositoryPool,
}

macro_rules! execute_on_backend {
    ($store:ident, $operation:ident $(, $arg:ident)*) => {
        with_db!(&$store.pool, |Db, conn, _dialect| {
            $operation!(Db, &mut *conn, _dialect $(, $arg)*)
        })
    };
}

#[derive(FromRow)]
struct AuditRow {
    id: i64,
    created_at: i64,
    actor: String,
    actor_detail: Option<String>,
    member_id: Option<i64>,
    member_name: Option<String>,
    source: String,
    client: Option<String>,
    ip: Option<String>,
    action: String,
    object_type: String,
    object_id: Option<i64>,
    before: Option<String>,
    after: Option<String>,
    changes: Option<String>,
}

impl From<AuditRow> for AuditRecord {
    fn from(row: AuditRow) -> Self {
        let parse = |json: Option<String>| json.and_then(|s| serde_json::from_str(&s).ok());
        let before = parse(row.before);
        let after = parse(row.after);
        let mut changes: Vec<FieldChange> = row
            .changes
            .and_then(|json| serde_json::from_str(&json).ok())
            .unwrap_or_default();
        if changes.is_empty()
            && let (Some(b), Some(a)) = (&before, &after)
        {
            // Entries from before the changes field was stored.
            changes = diff(b, a, &NOT_CHANGES);
        }
        Self {
            id: row.id,
            created_at: row.created_at,
            actor: Actor::from_parts(&row.actor, row.actor_detail),
            member: row.member_id.zip(row.member_name),
            source: Source::from_name(&row.source),
            client: row.client,
            ip: row.ip,
            action: row.action,
            object_type: row.object_type,
            object_id: row.object_id,
            before,
            after,
            changes,
        }
    }
}

fn filter_audit<DB: Database>(
    select: &'static str,
    dialect: Dialect,
    q: &AuditQuery,
    list: bool,
) -> QueryBuilder<DB>
where
    for<'a> String: Encode<'a, DB> + Type<DB>,
    for<'a> &'a str: Encode<'a, DB> + Type<DB>,
    for<'a> i64: Encode<'a, DB> + Type<DB>,
{
    let mut query = QueryBuilder::new(select);
    query.push(" FROM audit_log WHERE 1 = 1");
    for (condition, value) in [
        (" AND id < ", q.before_id.filter(|_| list)),
        (" AND object_id = ", q.object_id),
        (" AND created_at >= ", q.since_ms),
        (" AND created_at < ", q.until_ms),
    ] {
        if let Some(value) = value {
            query.push(condition).push_bind(value);
        }
    }
    let filters = [
        ("member_id", any_of(&q.member_id), true),
        (
            "object_type",
            if list { any_of(&q.object_type) } else { None },
            false,
        ),
        ("action", if list { any_of(&q.action) } else { None }, false),
        ("source", if list { any_of(&q.source) } else { None }, false),
    ];
    for (column, values, numeric) in filters {
        if let Some(values) = values {
            query.push(" AND ").push(column).push(" IN (");
            dialect.push_json_list(&mut query, values, numeric);
            query.push(")");
        }
    }
    if let Some(search) = &q.search {
        let (before, after) = dialect.audit_values();
        let pattern = contains_pattern(search);
        query
            .push(" AND (CAST(object_id AS ")
            .push(dialect.text_type())
            .push(") = ")
            .push_bind(search.trim());
        for column in ["member_name", "ip", before, after] {
            query.push(" OR ");
            push_contains(&mut query, column, &pattern);
        }
        query.push(")");
    }
    query
}

macro_rules! record_entry {
    ($db:ty, $conn:expr, $dialect:expr, $entry:ident) => {{
        let (kind, detail) = $entry.actor.parts();
        let json = |v: &Option<serde_json::Value>| v.as_ref().map(serde_json::Value::to_string);
        let changes = match (&$entry.before, &$entry.after) {
            (Some(b), Some(a)) => {
                Some(serde_json::to_string(&diff(b, a, &NOT_CHANGES)).unwrap_or_default())
            }
            _ => None,
        };
        let client = $entry
            .client
            .as_deref()
            .map(str::trim)
            .filter(|c| !c.is_empty())
            .map(|c| c.chars().take(CLIENT_MAX).collect::<String>());
        let (before, after) = $dialect.audit_values();
        let mut query = QueryBuilder::<$db>::new(
            "INSERT INTO audit_log (created_at, actor, actor_detail, source, client, ip,
                                    action, object_type, object_id, ",
        );
        query
            .push(before)
            .push(", ")
            .push(after)
            .push(", changes, member_id, member_name) ");
        query.push_values(std::iter::once($entry), |mut values, entry| {
            values
                .push_bind(unix_millis())
                .push_bind(kind)
                .push_bind(detail)
                .push_bind(entry.source.as_str())
                .push_bind(client.clone())
                .push_bind(&entry.ip)
                .push_bind(entry.action)
                .push_bind(entry.object_type)
                .push_bind(entry.object_id)
                .push_bind(json(&entry.before))
                .push_bind(json(&entry.after))
                .push_bind(changes.clone())
                .push_bind(entry.member.as_ref().map(|m| m.0))
                .push_bind(entry.member.as_ref().map(|m| m.1.as_str()));
        });
        query.build().execute($conn).await?;
    }};
}

macro_rules! count_groups {
    ($db:ty, $conn:expr, $dialect:expr, $filter:expr) => {{
        let mut query = filter_audit::<$db>(
            "SELECT object_type, action, source, count(*)",
            $dialect,
            $filter,
            false,
        );
        query.push(" GROUP BY object_type, action, source");
        query
            .build_query_as::<(String, String, String, i64)>()
            .persistent(false)
            .fetch_all($conn)
            .await?
    }};
}

macro_rules! count_actors {
    ($db:ty, $conn:expr, $dialect:expr, $since:ident, $until:ident, $name:ident, $offset:ident, $limit:ident) => {{
        let mut query = QueryBuilder::<$db>::new(
            "SELECT member_id, max(member_name) AS name, count(*) AS n
             FROM audit_log WHERE member_id IS NOT NULL",
        );
        if let Some(since) = $since {
            query.push(" AND created_at >= ").push_bind(since);
        }
        if let Some(until) = $until {
            query.push(" AND created_at < ").push_bind(until);
        }
        if let Some(name) = $name.filter(|name| !name.trim().is_empty()) {
            query.push(" AND ");
            push_contains(&mut query, "member_name", &contains_pattern(name));
        }
        query
            .push(" GROUP BY member_id ORDER BY n DESC, name, member_id LIMIT ")
            .push_bind(i64::from($limit.clamp(1, 100)))
            .push(" OFFSET ")
            .push_bind(i64::from($offset));
        query
            .build_query_as::<(i64, Option<String>, i64)>()
            .persistent(false)
            .fetch_all($conn)
            .await?
    }};
}

macro_rules! list_entries {
    ($db:ty, $conn:expr, $dialect:expr, $filter:expr) => {{
        let mut query = filter_audit::<$db>("SELECT *", $dialect, $filter, true);
        query
            .push(" ORDER BY id DESC LIMIT ")
            .push_bind(i64::from($filter.limit.clamp(1, 500)));
        query
            .build_query_as::<AuditRow>()
            .persistent(false)
            .fetch_all($conn)
            .await?
    }};
}

macro_rules! prune_entries {
    ($db:ty, $conn:expr, $dialect:expr, $cutoff:expr) => {{
        let mut query = QueryBuilder::<$db>::new("DELETE FROM audit_log WHERE created_at < ");
        query.push_bind($cutoff);
        query.build().execute($conn).await?.rows_affected()
    }};
}

impl AuditLog {
    pub(crate) fn new(pool: RepositoryPool) -> Self {
        Self { pool }
    }

    /// Records `entry` now.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn record(&self, entry: &AuditEntry) -> Result<(), StoreError> {
        execute_on_backend!(self, record_entry, entry);
        Ok(())
    }

    /// Counts entries by object type, action and source in the given scope.
    /// The selected type, action and source do not filter these counts.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn groups(&self, q: &AuditQuery) -> Result<Vec<AuditGroup>, StoreError> {
        let rows = execute_on_backend!(self, count_groups, q);
        Ok(rows
            .into_iter()
            .map(|(object_type, action, source, count)| AuditGroup {
                object_type,
                action,
                source: Source::from_name(&source),
                count,
            })
            .collect())
    }

    /// People matching the name and time range, by number of entries.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn actors(
        &self,
        since_ms: Option<i64>,
        until_ms: Option<i64>,
        name: Option<&str>,
        offset: u32,
        limit: u32,
    ) -> Result<Vec<AuditActor>, StoreError> {
        let rows = execute_on_backend!(self, count_actors, since_ms, until_ms, name, offset, limit);
        Ok(rows
            .into_iter()
            .map(|(member_id, name, count)| AuditActor {
                member_id,
                name: name.unwrap_or_default(),
                count,
            })
            .collect())
    }

    /// Entries matching `q`, newest first.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn list(&self, q: &AuditQuery) -> Result<Vec<AuditRecord>, StoreError> {
        let rows = execute_on_backend!(self, list_entries, q);
        Ok(rows.into_iter().map(AuditRecord::from).collect())
    }

    /// Deletes entries older than `cutoff_ms` and returns how many went.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn prune(&self, cutoff_ms: i64) -> Result<u64, StoreError> {
        Ok(execute_on_backend!(self, prune_entries, cutoff_ms))
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use serde_json::json;

    use super::*;
    use crate::{SecretKey, Store};

    async fn audit() -> AuditLog {
        Store::in_memory(SecretKey::generate().unwrap().0)
            .await
            .unwrap()
            .audit_log()
    }

    fn entry(action: &'static str, id: i64) -> AuditEntry {
        AuditEntry {
            actor: Actor::Session("abcd1234".into()),
            member: None,
            source: Source::Web,
            client: Some("Mozilla/5.0".into()),
            ip: Some("10.0.0.1".into()),
            action,
            object_type: "api_key",
            object_id: Some(id),
            before: None,
            after: Some(json!({"name": "t", "enabled": true})),
        }
    }

    #[test]
    fn diff_lists_changed_top_level_fields() {
        let before = json!({"name": "a", "weight": 1, "models": ["x"], "updated_at": 1, "gone": 1});
        let after =
            json!({"name": "a", "weight": 3, "models": ["x", "y"], "updated_at": 2, "new": true});
        let fields: Vec<String> = diff(&before, &after, &NOT_CHANGES)
            .into_iter()
            .map(|c| c.field)
            .collect();
        assert_eq!(fields, ["gone", "models", "new", "weight"]);
    }

    #[tokio::test]
    async fn record_and_query() {
        let a = audit().await;
        a.record(&entry("api_key.create", 1)).await.unwrap();
        a.record(&AuditEntry {
            before: Some(json!({"enabled": true})),
            after: Some(json!({"enabled": false})),
            ..entry("api_key.update", 1)
        })
        .await
        .unwrap();
        a.record(&AuditEntry {
            actor: Actor::Cli,
            source: Source::Cli,
            client: Some("alice@build-01".into()),
            ip: None,
            object_type: "group",
            ..entry("group.create", 9)
        })
        .await
        .unwrap();

        let all = a
            .list(&AuditQuery {
                limit: 10,
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(all.len(), 3);
        assert_eq!(all[0].action, "group.create");
        assert_eq!(all[0].actor, Actor::Cli);
        assert_eq!(all[1].before, Some(json!({"enabled": true})));
        assert_eq!(all[1].after, Some(json!({"enabled": false})));
        assert_eq!(
            all[1].changes,
            [FieldChange {
                field: "enabled".into(),
                from: json!(true),
                to: json!(false)
            }]
        );
        assert!(all[2].changes.is_empty(), "a create lists no changes");
        assert_eq!(
            (all[0].source, all[0].client.as_deref()),
            (Source::Cli, Some("alice@build-01"))
        );
        assert_eq!(all[2].actor, Actor::Session("abcd1234".into()));

        let token_1 = a
            .list(&AuditQuery {
                object_type: vec!["api_key".into()],
                object_id: Some(1),
                limit: 10,
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(token_1.len(), 2);
        let older = a
            .list(&AuditQuery {
                before_id: Some(all[1].id),
                limit: 10,
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(older.len(), 1);

        // Filters: by action, member, source, time, and a search.
        let by = |q: AuditQuery| {
            let log = a.clone();
            async move { log.list(&AuditQuery { limit: 50, ..q }).await.unwrap() }
        };
        assert_eq!(
            by(AuditQuery {
                action: vec!["group.create".into()],
                ..Default::default()
            })
            .await
            .len(),
            1
        );
        assert!(
            by(AuditQuery {
                source: vec!["cli".into(), "api".into()],
                ..Default::default()
            })
            .await
            .iter()
            .all(|e| e.source == Source::Cli)
        );
        assert!(
            by(AuditQuery {
                since_ms: Some(i64::MAX),
                ..Default::default()
            })
            .await
            .is_empty()
        );
        // A search finds the object by id.
        assert_eq!(
            by(AuditQuery {
                search: Some("9".into()),
                ..Default::default()
            })
            .await[0]
                .action,
            "group.create"
        );
        // `_` and `%` are matched literally.
        assert!(
            by(AuditQuery {
                search: Some("%".into()),
                ..Default::default()
            })
            .await
            .is_empty()
        );
        // Counted by type, action and source, whatever those filters say.
        let groups = a
            .groups(&AuditQuery {
                source: vec!["web".into()],
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(groups.iter().map(|g| g.count).sum::<i64>(), 3);
        assert!(
            groups
                .iter()
                .any(|g| g.action == "group.create" && g.source == Source::Cli && g.count == 1)
        );
        assert_eq!(a.prune(i64::MAX).await.unwrap(), 3);
    }
}
