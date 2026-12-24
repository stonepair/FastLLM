//! ClickHouse owns operational detail. Billing and the delivery lease stay in SQL.

use std::fmt::{self, Write as _};
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU32, Ordering},
};
use std::time::Duration;

use reqwest::{Client, Url};
use serde::{Serialize, de::DeserializeOwned};
use uuid::Uuid;

use super::{ClaimedLogEvent, RequestLogRecord};
use crate::StoreError;

mod hourly;
mod queries;

pub(super) const TABLE: &str = "fastllm_request_logs";
const SOURCE: &str = "fastllm_request_logs FINAL";
const COLUMNS: &str = "id Int64, created_at Int64, api_key_id Nullable(Int64),
    upstream_id Nullable(Int64), upstream_name Nullable(String), model LowCardinality(String),
    protocol LowCardinality(String), upstream_protocol Nullable(String), status UInt16,
    outcome LowCardinality(String), stream Bool, attempts UInt32, hops UInt32,
    first_byte_ms Nullable(UInt32), duration_ms UInt32, overhead_us Nullable(UInt32),
    input_tokens UInt64, cache_read_tokens UInt64, cache_write_tokens UInt64,
    cache_write_long_tokens UInt64, output_tokens UInt64, reasoning_tokens UInt64,
    audio_input_tokens UInt64, audio_output_tokens UInt64, web_searches UInt64,
    web_fetches UInt64 DEFAULT 0, client_web_fetches UInt64 DEFAULT 0, client_agent Nullable(String),
    user_agent Nullable(String), client_hint Nullable(String),
    user_id Nullable(Int64), member_id Nullable(Int64), project_id Nullable(Int64),
    org_id Nullable(Int64), cost Nullable(Int64), upstream_cost Nullable(Int64),
    upstream_cost_ratio_ppm Nullable(Int64), original_charge Nullable(String), service_tier Nullable(String), usage_estimated Bool,
    request_id Nullable(String), approval_id Nullable(String), route_groups Nullable(String), route_trace Nullable(String), origin LowCardinality(String)";

/// HTTP client for a dedicated ClickHouse request log table.
#[derive(Clone)]
pub struct ClickHouseLogs {
    client: Client,
    endpoint: Url,
    username: String,
    password: Option<String>,
    database: String,
    retention_days: Arc<AtomicU32>,
    hourly_ready: Arc<AtomicBool>,
}

impl fmt::Debug for ClickHouseLogs {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClickHouseLogs").finish_non_exhaustive()
    }
}

#[derive(Serialize)]
struct VersionedLog<'a> {
    #[serde(flatten)]
    record: &'a RequestLogRecord,
    event_version: i64,
    retention_anchor: i64,
}

impl ClickHouseLogs {
    /// Parse a `clickhouse://` (HTTP) or `clickhouses://` (HTTPS) DSN.
    ///
    /// # Errors
    /// Fails for an invalid DSN or HTTP client configuration.
    pub fn open(dsn: &str) -> Result<Self, StoreError> {
        let invalid = || {
            StoreError::Invalid(
                "expected clickhouse[s]://[user:password@]host[:port]/database".into(),
            )
        };
        let (scheme, address) = dsn.split_once("://").ok_or_else(invalid)?;
        let transport = match scheme {
            "clickhouse" => "http",
            "clickhouses" => "https",
            _ => return Err(invalid()),
        };
        let mut endpoint =
            Url::parse(&format!("{transport}://{address}")).map_err(|_| invalid())?;
        let database = endpoint.path().trim_start_matches('/').to_owned();
        if endpoint.host().is_none()
            || endpoint.query().is_some()
            || endpoint.fragment().is_some()
            || database.is_empty()
            || !database
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_')
        {
            return Err(invalid());
        }
        let decode = |value: &str| {
            percent_encoding::percent_decode_str(value)
                .decode_utf8()
                .map(|value| value.into_owned())
                .map_err(|_| invalid())
        };
        let username = if endpoint.username().is_empty() {
            "default".to_owned()
        } else {
            decode(endpoint.username())?
        };
        if username.contains(':') {
            return Err(invalid());
        }
        let password = endpoint.password().map(decode).transpose()?;
        endpoint.set_username("").map_err(|()| invalid())?;
        endpoint.set_password(None).map_err(|()| invalid())?;
        endpoint.set_path("/");
        if endpoint.port().is_none() && transport == "http" {
            // An explicitly specified HTTP default port is normalized by Url.
            let authority = address.split('/').next().unwrap_or_default();
            if !authority.ends_with(":80") {
                endpoint.set_port(Some(8123)).map_err(|()| invalid())?;
            }
        }
        let client = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(|_| StoreError::ClickHouse("could not initialize the HTTP client".into()))?;
        Ok(Self {
            client,
            endpoint,
            username,
            password,
            database,
            retention_days: Arc::default(),
            hourly_ready: Arc::default(),
        })
    }

    #[cfg(test)]
    pub(super) async fn test_database(&self) -> Self {
        let database = format!("fastllm_test_{}", Uuid::now_v7().simple());
        self.execute(&format!("CREATE DATABASE {database}"), None)
            .await
            .unwrap();
        Self {
            database,
            retention_days: Arc::default(),
            hourly_ready: Arc::default(),
            ..self.clone()
        }
    }

    #[cfg(test)]
    pub(super) async fn drop_test_database(&self) {
        self.execute(&format!("DROP DATABASE {} SYNC", self.database), None)
            .await
            .unwrap();
    }

    pub(super) async fn execute(
        &self,
        sql: &str,
        data: Option<String>,
    ) -> Result<String, StoreError> {
        self.execute_in_session(sql, data, None).await
    }

    async fn execute_in_session(
        &self,
        sql: &str,
        data: Option<String>,
        session: Option<&str>,
    ) -> Result<String, StoreError> {
        let mut endpoint = self.endpoint.clone();
        endpoint.query_pairs_mut().extend_pairs([
            ("database", self.database.as_str()),
            ("wait_end_of_query", "1"),
            ("async_insert", "0"),
            ("parallel_view_processing", "0"),
            ("insert_deduplicate", "0"),
            ("optimize_move_to_prewhere_if_final", "0"),
            ("do_not_merge_across_partitions_select_final", "1"),
            ("output_format_json_quote_64bit_integers", "0"),
        ]);
        if let Some(session) = session {
            endpoint
                .query_pairs_mut()
                .extend_pairs([("session_id", session), ("session_timeout", "60")]);
        }
        let body = if let Some(data) = data {
            endpoint.query_pairs_mut().append_pair("query", sql);
            data
        } else {
            sql.to_owned()
        };
        let request = self
            .client
            .post(endpoint)
            .basic_auth(&self.username, self.password.as_deref())
            .body(body);
        let response = request.send().await.map_err(|error| http_error(&error))?;
        let status = response.status();
        // ClickHouse errors may include query values. Only retain the numeric code.
        let code = response
            .headers()
            .get("x-clickhouse-exception-code")
            .and_then(|header| header.to_str().ok())
            .and_then(|code| code.parse::<u32>().ok());
        if !status.is_success() || code.is_some_and(|code| code != 0) {
            return Err(StoreError::ClickHouse(format!(
                "HTTP {status}, exception code {code:?}"
            )));
        }
        response.text().await.map_err(|error| http_error(&error))
    }

    async fn select<T: DeserializeOwned>(
        &self,
        sql: &str,
        format: &str,
    ) -> Result<Vec<T>, StoreError> {
        let response = self
            .execute(&format!("{sql} FORMAT {format}"), None)
            .await?;
        response
            .lines()
            .map(|line| {
                serde_json::from_str(line)
                    .map_err(|_| StoreError::ClickHouse("invalid query result".into()))
            })
            .collect()
    }

    async fn objects<T: DeserializeOwned>(&self, sql: &str) -> Result<Vec<T>, StoreError> {
        self.select(sql, "JSONEachRow").await
    }

    async fn tuples<T: DeserializeOwned>(&self, sql: &str) -> Result<Vec<T>, StoreError> {
        self.select(sql, "JSONCompactEachRow").await
    }

    pub(super) async fn prepare(&self, source_id: &str) -> Result<String, StoreError> {
        let source = Uuid::parse_str(source_id)
            .map_err(|_| StoreError::Invalid("invalid request log source ID".into()))?;
        self.execute(&format!(
            "CREATE TABLE IF NOT EXISTS {TABLE} ({COLUMNS},
                event_version Int64, retention_anchor Int64,
                retention_time DateTime MATERIALIZED toDateTime(intDiv(retention_anchor, 1000), 'UTC'))
             ENGINE = ReplacingMergeTree(event_version)
             PARTITION BY toYYYYMM(retention_time) ORDER BY id
             SETTINGS fsync_after_insert = 1, fsync_part_directory = 1
             COMMENT '{source}'"
        ), None).await?;
        let id = self.identity(source_id).await?;
        self.upgrade_fetch_columns().await?;
        Ok(id)
    }

    pub(super) async fn upgrade_fetch_columns(&self) -> Result<(), StoreError> {
        self.execute(&format!("ALTER TABLE {TABLE} ADD COLUMN IF NOT EXISTS web_fetches UInt64 DEFAULT 0, ADD COLUMN IF NOT EXISTS client_web_fetches UInt64 DEFAULT 0, ADD COLUMN IF NOT EXISTS client_agent Nullable(String), ADD COLUMN IF NOT EXISTS user_agent Nullable(String), ADD COLUMN IF NOT EXISTS client_hint Nullable(String), ADD COLUMN IF NOT EXISTS original_charge Nullable(String), ADD COLUMN IF NOT EXISTS approval_id Nullable(String), ADD COLUMN IF NOT EXISTS route_groups Nullable(String), ADD COLUMN IF NOT EXISTS route_trace Nullable(String)"), None).await?;
        Ok(())
    }

    pub(super) async fn identity(&self, source_id: &str) -> Result<String, StoreError> {
        let rows: Vec<(String, String, String)> = self
            .tuples(&format!(
                "SELECT uuid, comment, engine FROM system.tables
             WHERE database = currentDatabase() AND name = '{TABLE}'"
            ))
            .await?;
        match rows.as_slice() {
            [(id, owner, engine)] if Uuid::parse_str(id).is_ok_and(|id| !id.is_nil()) && owner == source_id
                && engine == "ReplacingMergeTree" => Ok(id.clone()),
            _ => Err(StoreError::Invalid(
                "ClickHouse request log table is absent or belongs to a different business database".into()
            )),
        }
    }

    async fn insert<'a>(
        &self,
        rows: impl IntoIterator<Item = VersionedLog<'a>>,
    ) -> Result<(), StoreError> {
        let mut data = Vec::new();
        for row in rows {
            serde_json::to_writer(&mut data, &row)
                .map_err(|_| StoreError::ClickHouse("could not encode a request log".into()))?;
            data.push(b'\n');
        }
        if !data.is_empty() {
            let data = String::from_utf8(data)
                .map_err(|_| StoreError::ClickHouse("invalid UTF-8 in request log batch".into()))?;
            let response = self
                .execute(
                    &format!("INSERT INTO {TABLE} FORMAT JSONEachRow"),
                    Some(data),
                )
                .await?;
            // Insert responses are empty. An error can arrive in the body
            // after HTTP headers have already been sent.
            if !response.trim().is_empty() {
                return Err(StoreError::ClickHouse("unexpected insert response".into()));
            }
        }
        Ok(())
    }

    pub(super) async fn insert_history(&self, rows: &[RequestLogRecord]) -> Result<(), StoreError> {
        self.insert(rows.iter().map(|record| VersionedLog {
            record,
            event_version: 0,
            retention_anchor: record.created_at,
        }))
        .await
    }

    pub(super) fn decode_event(
        event: &ClaimedLogEvent,
    ) -> Result<(RequestLogRecord, i64, i64), StoreError> {
        let (version, record) = event.decode()?;
        // Both versions belong to the same immutable month and expire together.
        let timestamp = event
            .operation_id
            .strip_prefix("request-")
            .and_then(|id| Uuid::parse_str(id).ok())
            .filter(|id| id.get_version_num() == 7)
            .and_then(|id| id.get_timestamp())
            .ok_or_else(|| {
                StoreError::Invalid(
                    "ClickHouse delivery requires a UUIDv7 request operation ID".into(),
                )
            })?;
        let (seconds, nanos) = timestamp.to_unix();
        let anchor = i64::try_from(seconds).map_err(|_| {
            StoreError::Invalid("request operation timestamp is out of range".into())
        })? * 1000
            + i64::from(nanos / 1_000_000);
        Ok((record, version as i64, anchor))
    }

    pub(super) async fn insert_events(
        &self,
        rows: &[(RequestLogRecord, i64, i64)],
    ) -> Result<(), StoreError> {
        self.insert(rows.iter().map(|(record, version, anchor)| VersionedLog {
            record,
            event_version: *version,
            retention_anchor: *anchor,
        }))
        .await
    }

    pub(super) async fn historical_rows(
        &self,
        ids: &[i64],
    ) -> Result<Vec<RequestLogRecord>, StoreError> {
        self.objects(&format!(
            "SELECT * FROM {SOURCE} WHERE id IN ({}) ORDER BY id",
            csv(ids)
        ))
        .await
    }

    pub(super) async fn row_count(&self) -> Result<u64, StoreError> {
        let rows: Vec<(u64,)> = self
            .tuples(&format!("SELECT count() FROM {SOURCE}"))
            .await?;
        rows.first()
            .map(|row| row.0)
            .ok_or_else(|| StoreError::ClickHouse("missing count".into()))
    }

    /// Apply the platform retention policy with native TTL merges.
    ///
    /// # Errors
    /// Fails if the table definition cannot be read or updated.
    pub async fn sync_retention(&self, days: u32) -> Result<(), StoreError> {
        let rows: Vec<(String,)> = self.tuples(&format!(
            "SELECT create_table_query FROM system.tables WHERE database = currentDatabase() AND name = '{TABLE}'"
        )).await?;
        let Some((ddl,)) = rows.first() else {
            return Err(StoreError::ClickHouse(
                "request log table is missing".into(),
            ));
        };
        let ttl = format!("TTL retention_time + toIntervalDay({days})");
        if days != 0 && !ddl.lines().any(|line| line.trim() == ttl) {
            self.execute(&format!("ALTER TABLE {TABLE} MODIFY {ttl}"), None)
                .await?;
        } else if days == 0
            && ddl
                .lines()
                .any(|line| line.trim_start().starts_with("TTL "))
        {
            self.execute(&format!("ALTER TABLE {TABLE} REMOVE TTL"), None)
                .await?;
        }
        self.retention_days.store(days, Ordering::Relaxed);
        Ok(())
    }

    fn retention_condition(&self) -> Option<String> {
        let days = self.retention_days.load(Ordering::Relaxed);
        (days != 0).then(|| format!("retention_time >= now('UTC') - toIntervalDay({days})"))
    }

    fn live_source(&self) -> String {
        // TTL merges remove data asynchronously.
        self.retention_condition().map_or_else(
            || SOURCE.to_owned(),
            |condition| format!("(SELECT * FROM {SOURCE} WHERE {condition})"),
        )
    }

    pub(super) async fn prune(&self, cutoff: i64) -> Result<u64, StoreError> {
        let rows: Vec<(u64,)> = self
            .tuples(&format!(
                "SELECT count() FROM {SOURCE} WHERE retention_anchor < {cutoff}"
            ))
            .await?;
        self.execute(&format!(
            "ALTER TABLE {TABLE} DELETE WHERE retention_anchor < {cutoff} SETTINGS mutations_sync = 1"
        ), None).await?;
        Ok(rows.first().map_or(0, |row| row.0))
    }
}

fn csv<T: fmt::Display>(items: &[T]) -> String {
    let mut output = String::new();
    for (index, item) in items.iter().enumerate() {
        if index != 0 {
            output.push(',');
        }
        let _ = write!(output, "{item}");
    }
    output
}

fn http_error(error: &reqwest::Error) -> StoreError {
    let kind = if error.is_timeout() {
        "timed out"
    } else if error.is_connect() {
        "connection failed"
    } else {
        "HTTP transfer failed"
    };
    StoreError::ClickHouse(kind.into())
}

#[cfg(test)]
mod upgrade_tests {
    use super::*;

    #[tokio::test]
    #[ignore = "requires FASTLLM_TEST_CLICKHOUSE_URL"]
    async fn adds_fields_to_existing_clickhouse_log_table() {
        let base =
            ClickHouseLogs::open(&std::env::var("FASTLLM_TEST_CLICKHOUSE_URL").unwrap()).unwrap();
        let logs = base.test_database().await;
        let source = Uuid::now_v7().to_string();
        let old = COLUMNS
            .replace("web_fetches UInt64 DEFAULT 0, client_web_fetches UInt64 DEFAULT 0, client_agent Nullable(String), user_agent Nullable(String), client_hint Nullable(String),", "")
            .replace("approval_id Nullable(String), ", "")
            .replace("route_groups Nullable(String), route_trace Nullable(String), ", "");
        logs.execute(&format!("CREATE TABLE {TABLE} ({old}, event_version Int64, retention_anchor Int64, retention_time DateTime MATERIALIZED toDateTime(intDiv(retention_anchor, 1000), 'UTC')) ENGINE = ReplacingMergeTree(event_version) PARTITION BY toYYYYMM(retention_time) ORDER BY id COMMENT '{source}'"), None).await.unwrap();
        logs.prepare(&source).await.unwrap();
        logs.upgrade_fetch_columns().await.unwrap();
        let rows: Vec<(u64,)> = logs.tuples(&format!("SELECT count() FROM system.columns WHERE database = currentDatabase() AND table = '{TABLE}' AND name IN ('web_fetches', 'client_web_fetches', 'client_agent', 'user_agent', 'client_hint', 'approval_id', 'route_groups', 'route_trace')")).await.unwrap();
        assert_eq!(rows[0].0, 8);
        logs.drop_test_database().await;
    }
}
