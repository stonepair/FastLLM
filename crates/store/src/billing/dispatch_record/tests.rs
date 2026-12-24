#![allow(clippy::unwrap_used)]

use serde_json::{Value, json};
use sqlx::QueryBuilder;

use super::{DecodeError, VERSION, decode, encode};
use crate::repository::{RepositoryPool, with_db};
use crate::{
    AccountKind, Accounts, LogQuery, NetworkStore, Outcome, RelayBilling, RequestLogRecord,
    RequestLogs, Role, SecretKey, Settlement, Store, StoreError,
};

// The unversioned JSON shape written before the storage format was defined.
const LEGACY: &str = include_str!("legacy.json");

#[test]
fn versioned_record_preserves_the_legacy_format() {
    let old: RequestLogRecord = serde_json::from_str(LEGACY).unwrap();
    assert_eq!(decode(LEGACY).unwrap(), old);

    let evidence = encode(&old).unwrap();
    assert_eq!(decode(&evidence).unwrap(), old);
    let mut expected: Value = serde_json::from_str(LEGACY).unwrap();
    expected["reconciliation_version"] = json!(VERSION);
    assert_eq!(serde_json::from_str::<Value>(&evidence).unwrap(), expected);
    assert_eq!(
        serde_json::from_str::<RequestLogRecord>(&evidence).unwrap(),
        old
    );

    expected["reconciliation_version"] = json!(255);
    assert!(matches!(
        decode(&expected.to_string()),
        Err(DecodeError::Unsupported(255))
    ));
    assert!(matches!(
        decode(r#"{"reconciliation_version": 255}"#),
        Err(DecodeError::Unsupported(255))
    ));
    assert!(matches!(
        decode(r#"{"reconciliation_version": 1}"#),
        Err(DecodeError::Malformed(_))
    ));
}

#[tokio::test]
async fn failed_archive_or_unsupported_version_keeps_the_hold() {
    let store = Store::in_memory(SecretKey::generate().unwrap().0)
        .await
        .unwrap();
    let billing = store.relay_billing();
    sqlx::query(
        "INSERT INTO billing_holds (id, account_id, expires_at, upstream_attempt)
                 VALUES ('retry-hold', 1, 1, ?)",
    )
    .bind(r#"{"reconciliation_version":2}"#)
    .execute(&store.pool)
    .await
    .unwrap();
    assert!(matches!(
        billing.recover_request_holds().await,
        Err(StoreError::Invalid(message)) if message.contains("unsupported reconciliation record version 2")
    ));
    let evidence: String =
        sqlx::query_scalar("SELECT upstream_attempt FROM billing_holds WHERE id = 'retry-hold'")
            .fetch_one(&store.pool)
            .await
            .unwrap();
    assert_eq!(evidence, r#"{"reconciliation_version":2}"#);

    sqlx::query("UPDATE billing_holds SET upstream_attempt = '{' WHERE id = 'retry-hold'")
        .execute(&store.pool)
        .await
        .unwrap();
    sqlx::query(
        "CREATE TRIGGER reject_quarantine BEFORE INSERT ON relay_reconciliation_quarantine
                 BEGIN SELECT RAISE(ABORT, 'archive unavailable'); END",
    )
    .execute(&store.pool)
    .await
    .unwrap();
    assert!(matches!(
        billing.recover_request_holds().await,
        Err(StoreError::Database(_))
    ));
    let evidence: String =
        sqlx::query_scalar("SELECT upstream_attempt FROM billing_holds WHERE id = 'retry-hold'")
            .fetch_one(&store.pool)
            .await
            .unwrap();
    assert_eq!(evidence, "{");
}

async fn check_recovery(
    pool: RepositoryPool,
    billing: RelayBilling,
    logs: RequestLogs,
    accounts: Accounts,
) -> Result<(), StoreError> {
    let model = format!("dispatch-{}", uuid::Uuid::now_v7());
    let versioned = format!("{model}-v1");
    let legacy = format!("{model}-legacy");
    let malformed = format!("{model}-malformed");
    let wrong_shape = format!("{model}-wrong-shape");
    let damaged = [
        (&malformed, "{"),
        (&wrong_shape, r#"{"reconciliation_version":1}"#),
    ];
    let account = accounts
        .create_account(&model, Role::User, AccountKind::Personal)
        .await?;
    accounts.adjust_balance(account, 100).await?;
    let mut evidence: Value = serde_json::from_str(LEGACY).unwrap();
    evidence["model"] = json!(&model);
    let evidence = evidence.to_string();
    let record: RequestLogRecord = serde_json::from_str(&evidence).unwrap();

    with_db!(&pool, |Db, conn, _dialect| {
        let mut insert = QueryBuilder::<Db>::new(
            "INSERT INTO billing_holds (id, account_id, amount, expires_at, upstream_attempt) ",
        );
        insert.push_values(
            [
                (&legacy, 4102444800_i64, Some(evidence.as_str())),
                (&versioned, 4102444800, None),
            ]
            .into_iter()
            .chain(
                damaged
                    .iter()
                    .map(|&(id, evidence)| (id, 1, Some(evidence))),
            ),
            |mut row, (id, expires_at, evidence)| {
                row.push_bind(id)
                    .push_bind(account)
                    .push("10")
                    .push_bind(expires_at)
                    .push_bind(evidence);
            },
        );
        insert.build().execute(&mut *conn).await?;
        Ok::<(), StoreError>(())
    })?;

    assert!(
        billing
            .note_upstream_attempt(&versioned, None, &record)
            .await
            .unwrap()
    );
    with_db!(&pool, |Db, conn, _dialect| {
        let written: String =
            QueryBuilder::<Db>::new("SELECT upstream_attempt FROM billing_holds WHERE id = ")
                .push_bind(&versioned)
                .build_query_scalar()
                .fetch_one(&mut *conn)
                .await?;
        let stored: Value = serde_json::from_str(&written).unwrap();
        assert_eq!(stored["reconciliation_version"], json!(VERSION));
        QueryBuilder::<Db>::new("UPDATE billing_holds SET expires_at = 1 WHERE id IN (")
            .push_bind(&legacy)
            .push(", ")
            .push_bind(&versioned)
            .push(")")
            .build()
            .execute(&mut *conn)
            .await?;
        Ok::<(), StoreError>(())
    })?;

    let (first, second) = tokio::join!(
        billing.recover_request_holds(),
        billing.recover_request_holds()
    );
    assert_eq!(first? + second?, 2);
    assert_eq!(billing.recover_request_holds().await?, 0);
    let recovered = logs
        .list(&LogQuery {
            model: vec![model.clone()],
            limit: 10,
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(recovered.len(), 2);
    for mut log in recovered {
        log.id = 0;
        assert_eq!(log, record);
    }

    with_db!(&pool, |Db, conn, _dialect| {
        for &(id, evidence) in &damaged {
            let archived: (i64, i64, i64, String, String) = QueryBuilder::<Db>::new(
                "SELECT account_id, amount, expires_at, upstream_attempt, decode_error
                 FROM relay_reconciliation_quarantine WHERE operation_id = ",
            )
            .push_bind(id)
            .build_query_as()
            .fetch_one(&mut *conn)
            .await?;
            assert_eq!(
                (archived.0, archived.1, archived.2, archived.3.as_str()),
                (account, 10, 1, evidence)
            );
            assert!(!archived.4.is_empty());
            for (table, key) in [
                ("billing_holds", "id"),
                ("request_logs", "operation_id"),
                ("settlements", "id"),
            ] {
                let count: i64 = QueryBuilder::<Db>::new("SELECT count(*) FROM ")
                    .push(table)
                    .push(" WHERE ")
                    .push(key)
                    .push(" = ")
                    .push_bind(id)
                    .build_query_scalar()
                    .fetch_one(&mut *conn)
                    .await?;
                assert_eq!(count, 0);
            }
        }
        Ok::<(), StoreError>(())
    })?;

    assert_eq!(accounts.user(account).await?.balance, 100);
    let batch = Settlement {
        id: malformed.clone(),
        by_account: [(account, 10)].into(),
        by_api_key: Default::default(),
        by_project: Default::default(),
        by_member: Default::default(),
        at: fastllm_core::clock::unix_secs(),
        tz: fastllm_core::ledger::utc(),
    };
    let completed = RequestLogRecord {
        status: 200,
        outcome: Outcome::Complete,
        cost: Some(10),
        user_id: Some(account),
        ..record
    };
    billing.settle_request(&batch, &completed).await?;
    billing.settle_request(&batch, &completed).await?;
    assert_eq!(accounts.user(account).await?.balance, 90);
    let settled = logs
        .list(&LogQuery {
            model: vec![model.clone()],
            status: vec![200],
            limit: 10,
            ..Default::default()
        })
        .await?;
    assert_eq!(settled.len(), 1);
    assert_eq!(settled[0].cost, Some(10));

    with_db!(&pool, |Db, conn, _dialect| {
        for (table, key) in [
            ("relay_reconciliation_quarantine", "operation_id"),
            ("settlements", "id"),
        ] {
            QueryBuilder::<Db>::new("DELETE FROM ")
                .push(table)
                .push(" WHERE ")
                .push(key)
                .push(" IN (")
                .push_bind(&malformed)
                .push(", ")
                .push_bind(&wrong_shape)
                .push(")")
                .build()
                .execute(&mut *conn)
                .await?;
        }
        for table in ["relay_reconciliation", "request_logs", "hourly_usage"] {
            QueryBuilder::<Db>::new("DELETE FROM ")
                .push(table)
                .push(" WHERE model = ")
                .push_bind(&model)
                .build()
                .execute(&mut *conn)
                .await?;
        }
        Ok::<(), StoreError>(())
    })?;
    accounts.delete_user(account).await?;
    Ok(())
}

#[tokio::test]
async fn sqlite_recovers_legacy_and_versioned_dispatch_records() {
    let store = Store::in_memory(SecretKey::generate().unwrap().0)
        .await
        .unwrap();
    Box::pin(check_recovery(
        store.repository_pool(),
        store.relay_billing(),
        store.request_logs(),
        store.accounts(),
    ))
    .await
    .unwrap();
}

async fn check_network_recovery(direct: &str, runtime: &str) {
    NetworkStore::migrate(direct).await.unwrap();
    let store = NetworkStore::open(runtime).await.unwrap();
    Box::pin(check_recovery(
        store.repository_pool(),
        store.relay_billing(),
        store.request_logs(),
        store.accounts(),
    ))
    .await
    .unwrap();
}

#[tokio::test]
#[ignore = "requires FASTLLM_TEST_POSTGRES_URL for a disposable database"]
async fn postgres_recovers_legacy_and_versioned_dispatch_records() {
    let url = std::env::var("FASTLLM_TEST_POSTGRES_URL").unwrap();
    Box::pin(check_network_recovery(&url, &url)).await;
}

#[tokio::test]
#[ignore = "requires FASTLLM_TEST_MYSQL_URL for a disposable database"]
async fn mysql_recovers_legacy_and_versioned_dispatch_records() {
    let url = std::env::var("FASTLLM_TEST_MYSQL_URL").unwrap();
    Box::pin(check_network_recovery(&url, &url)).await;
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL database and a PgBouncer transaction pool"]
async fn pgbouncer_recovers_legacy_and_versioned_dispatch_records() {
    let direct = std::env::var("FASTLLM_TEST_PGBOUNCER_MIGRATION_URL").unwrap();
    let runtime = std::env::var("FASTLLM_TEST_PGBOUNCER_URL").unwrap();
    Box::pin(check_network_recovery(&direct, &runtime)).await;
}
