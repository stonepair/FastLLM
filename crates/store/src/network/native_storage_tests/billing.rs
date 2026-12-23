use super::{Fixture, NetworkPool, NetworkStore, execute_fixture};
use crate::{
    AccountKind, GatewayStore, GroupRef, LogQuery, Role, SettingsScope, Settlement, SpendBy,
    SpendScope, StoreError, UsageSubject, request_logs::tests::row,
};
use fastllm_core::{
    ledger::{Ask, BillingStore, Refusal},
    reservation::Payer,
};
use serde_json::json;

pub(super) async fn exercise_billing(direct: &str, url: &str) {
    let fixture = Fixture::open(direct, url).await;
    let (writer, reader) = (&fixture.writer, &fixture.reader);
    let written = GatewayStore::Network(writer.clone(), fixture.master.clone());
    let observed = GatewayStore::Network(reader.clone(), fixture.master.clone());
    Box::pin(check_pricing(&written, &observed)).await;
    check_admission(writer, reader).await;
    check_request_writes(writer, reader, fixture.upstream_id).await;
    check_recovery(writer, reader, fixture.upstream_id).await;
    Box::pin(check_relay_billing(writer, reader)).await;
    fixture.cleanup().await;
}

pub(super) async fn exercise_logs(direct: &str, url: &str) {
    let fixture = Fixture::open(direct, url).await;
    let (writer, reader) = (&fixture.writer, &fixture.reader);
    check_weekly_segments(writer, reader).await;
    check_retention(writer, reader, fixture.upstream_id).await;
    Box::pin(check_log_reports(writer, reader, fixture.upstream_id)).await;
    Box::pin(check_weekly_retirement(writer, reader)).await;
    check_log_outbox(writer, reader).await;
    Box::pin(check_log_outbox_capacity(writer, reader)).await;
    Box::pin(check_delivery_target(writer, reader)).await;
    fixture.cleanup().await;
}

async fn check_delivery_target(writer: &NetworkStore, reader: &NetworkStore) {
    use crate::{LogEventVersion, RequestLogDeliveryWorker, SecretKey, Store};

    let source = Store::in_memory(SecretKey::generate().unwrap().0)
        .await
        .unwrap();
    let source_logs = source.request_logs();
    source_logs.activate_weekly_segments().await.unwrap();
    sqlx::query("UPDATE request_log_layout SET last_id = 1000000")
        .execute(&source.pool)
        .await
        .unwrap();
    let operation = "native-delivery";
    let user = source
        .billing()
        .create_user(operation, Role::User)
        .await
        .unwrap();
    let old = crate::RequestLogRecord {
        status: 499,
        outcome: crate::Outcome::GatewayError,
        user_id: Some(user),
        cost: None,
        input_tokens: 0,
        output_tokens: 0,
        cache_read_tokens: 0,
        cache_write_tokens: 0,
        reasoning_tokens: 0,
        ..row(1, None, operation)
    };
    sqlx::query(
        "INSERT INTO billing_holds (id, account_id, amount, expires_at, upstream_attempt)
         VALUES (?, ?, 10, 0, ?)",
    )
    .bind(operation)
    .bind(user)
    .bind(serde_json::to_string(&old).unwrap())
    .execute(&source.pool)
    .await
    .unwrap();
    let billing = source.relay_billing().with_log_outbox();
    assert_eq!(billing.recover_request_holds().await.unwrap(), 1);
    let queue = source_logs.outbox();
    let lease = std::time::Duration::from_secs(60);
    let recovered = queue.claim(1, lease).await.unwrap().pop().unwrap();
    let (version, initial) = recovered.decode().unwrap();
    assert_eq!(version, LogEventVersion::Recovered);
    let write_target = writer.request_logs();
    let read_target = reader.request_logs();
    let (first, replay) = tokio::join!(
        write_target.apply_log_event(&recovered),
        read_target.apply_log_event(&recovered),
    );
    assert_ne!(first.unwrap(), replay.unwrap());
    assert!(queue.acknowledge(&recovered).await.unwrap());
    let final_record = crate::RequestLogRecord {
        status: 200,
        outcome: crate::Outcome::Complete,
        cost: Some(10),
        created_at: fastllm_core::clock::unix_millis(),
        ..old
    };
    let settlement = Settlement {
        id: operation.into(),
        by_account: [(user, 10)].into(),
        by_api_key: Default::default(),
        by_project: Default::default(),
        by_member: Default::default(),
        at: fastllm_core::clock::unix_secs(),
        tz: fastllm_core::ledger::utc(),
    };
    billing
        .settle_request(&settlement, &final_record)
        .await
        .unwrap();
    let worker = RequestLogDeliveryWorker::new(queue, write_target);
    assert_eq!(
        worker.deliver_batch(10, lease).await.unwrap().acknowledged,
        1
    );
    assert!(!read_target.apply_log_event(&recovered).await.unwrap());
    let logs = read_target
        .list(&LogQuery {
            model: vec![operation.into()],
            limit: 10,
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(
        logs,
        [crate::RequestLogRecord {
            id: initial.id,
            ..final_record
        }]
    );
    macro_rules! totals {
        ($pool:expr) => {
            sqlx::query_as::<_, (i64, i64, i64)>(
                "SELECT CAST(SUM(requests) AS SIGNED), CAST(SUM(failed) AS SIGNED), CAST(SUM(cost) AS SIGNED)
                 FROM hourly_usage WHERE model = 'native-delivery'",
            ).fetch_one($pool).await.unwrap()
        };
    }
    let aggregate = match &reader.pool {
        NetworkPool::Postgres(pool) => sqlx::query_as(
            "SELECT SUM(requests)::bigint, SUM(failed)::bigint, SUM(cost)::bigint
             FROM hourly_usage WHERE model = 'native-delivery'",
        )
        .fetch_one(pool)
        .await
        .unwrap(),
        NetworkPool::Mysql(pool) => totals!(pool),
    };
    assert_eq!(aggregate, (1, 0, 10));
}

async fn check_log_outbox(writer: &NetworkStore, reader: &NetworkStore) {
    let billing = writer.relay_billing().with_log_outbox();
    let record = crate::RequestLogRecord {
        user_id: Some(-9100),
        cost: Some(10),
        ..row(
            fastllm_core::clock::unix_millis(),
            Some(-9101),
            "native-outbox",
        )
    };
    let settlement = |id: &str| Settlement {
        id: id.into(),
        by_account: [(-9100, 10)].into(),
        by_api_key: Default::default(),
        by_project: Default::default(),
        by_member: Default::default(),
        at: fastllm_core::clock::unix_secs(),
        tz: fastllm_core::ledger::utc(),
    };
    let first = settlement("native-outbox-first");
    let second = settlement("native-outbox-second");
    billing
        .settle_requests(&[(&first, &record), (&second, &record)])
        .await
        .unwrap();
    billing.settle_request(&first, &record).await.unwrap();
    let a = writer.request_logs().outbox();
    let b = reader.request_logs().outbox();
    let status = b.status().await.unwrap();
    assert_eq!((status.pending_events, status.slots_used), (2, 2));
    assert!(status.pending_payload_bytes > 0);
    assert!(status.oldest_created_at.is_some());
    let lease = std::time::Duration::from_secs(60);
    let (one, two) = tokio::join!(a.claim(1, lease), b.claim(1, lease));
    let one = one.unwrap().pop().unwrap();
    let two = two.unwrap().pop().unwrap();
    assert_ne!(one.event_id, two.event_id);
    assert_ne!(one.operation_id, two.operation_id);
    let (version, log) = one.decode().unwrap();
    assert_eq!(version, crate::LogEventVersion::Settled);
    assert_eq!(log.cost, Some(10));
    assert!(log.id > 0);
    assert!(a.claim(1, lease).await.unwrap().is_empty());
    assert!(a.acknowledge(&one).await.unwrap());
    assert!(
        b.retry_after(&two, std::time::Duration::from_secs(60), "test retry")
            .await
            .unwrap()
    );
    let failures = b.failed_events(Some(&two.operation_id), 10).await.unwrap();
    assert_eq!(failures.len(), 1);
    assert_eq!(failures[0].event_id, two.event_id);
    assert_eq!(failures[0].last_error, "test retry");
    assert_eq!(
        a.retry_failed_event(&two.event_id).await.unwrap(),
        crate::LogRetry::Scheduled
    );
    let retry = a.claim(1, lease).await.unwrap().pop().unwrap();
    assert_eq!(retry.event_id, two.event_id);
    assert_eq!(retry.attempts, 2);
    assert_eq!(
        b.retry_failed_event(&two.event_id).await.unwrap(),
        crate::LogRetry::ActiveLease
    );
    assert!(!b.acknowledge(&two).await.unwrap());
    assert!(a.acknowledge(&retry).await.unwrap());
    assert!(b.claim(1, lease).await.unwrap().is_empty());
    assert!(
        reader
            .request_logs()
            .list(&LogQuery {
                model: vec![record.model],
                limit: 10,
                ..Default::default()
            })
            .await
            .unwrap()
            .is_empty()
    );
}

async fn check_log_outbox_capacity(writer: &NetworkStore, reader: &NetworkStore) {
    let queue = writer.request_logs().outbox();
    let reader_queue = reader.request_logs().outbox();
    queue.set_capacity(2).await.unwrap();
    assert_eq!(reader_queue.capacity().await.unwrap().slots_used, 0);
    let customer = writer
        .accounts()
        .create_account("native-outbox-capacity", Role::User, AccountKind::Personal)
        .await
        .unwrap();
    let payer = |user| Payer {
        user,
        org: None,
        member: None,
        project: None,
        api_key: None,
    };
    let ask = Ask {
        model: "native-outbox-capacity",
        speed_tier: Default::default(),
        tools: Default::default(),
        body_bytes: 0,
        max_output: None,
        groups: &[],
    };
    let first = writer.relay_billing().with_log_outbox();
    let second = reader.relay_billing().with_log_outbox();
    let (a, b) = tokio::join!(
        first.admit_request("native-outbox-capacity-a", payer(-9100), ask, |_, _| Ok(
            None
        )),
        second.admit_request("native-outbox-capacity-b", payer(customer), ask, |_, _| Ok(
            None
        )),
    );
    let (id, user, rejected) = match (a, b) {
        (Ok(Ok(_)), Err(StoreError::RequestLogCapacity)) => (
            "native-outbox-capacity-a",
            -9100,
            "native-outbox-capacity-b",
        ),
        (Err(StoreError::RequestLogCapacity), Ok(Ok(_))) => (
            "native-outbox-capacity-b",
            customer,
            "native-outbox-capacity-a",
        ),
        _ => panic!("exactly one request may reserve the shared outbox capacity"),
    };
    assert!(!first.renew_request(rejected).await.unwrap());
    assert_eq!(reader_queue.capacity().await.unwrap().slots_used, 2);
    let operation = Settlement {
        id: id.into(),
        by_account: Default::default(),
        by_api_key: Default::default(),
        by_project: Default::default(),
        by_member: Default::default(),
        at: fastllm_core::clock::unix_secs(),
        tz: fastllm_core::ledger::utc(),
    };
    let record = crate::RequestLogRecord {
        user_id: Some(user),
        ..row(fastllm_core::clock::unix_millis(), None, ask.model)
    };
    second.settle_request(&operation, &record).await.unwrap();
    assert_eq!(queue.capacity().await.unwrap().slots_used, 1);
    let claim = reader_queue
        .claim(1, std::time::Duration::from_secs(60))
        .await
        .unwrap()
        .pop()
        .unwrap();
    assert!(queue.acknowledge(&claim).await.unwrap());
    assert_eq!(reader_queue.capacity().await.unwrap().slots_used, 0);
}

async fn check_weekly_retirement(writer: &NetworkStore, reader: &NetworkStore) {
    let writer_logs = writer.request_logs();
    let logs = reader.request_logs();
    let old = crate::RequestLogRecord {
        user_id: Some(-9100),
        ..row(1, Some(-9101), "native-retired-week")
    };
    writer_logs
        .insert(std::slice::from_ref(&old))
        .await
        .unwrap();
    let query = LogQuery {
        model: vec![old.model.clone()],
        limit: 10,
        ..Default::default()
    };
    assert_eq!(logs.list(&query).await.unwrap().len(), 1);
    writer
        .settings()
        .set(
            SettingsScope::Platform,
            &[("log_retention_days".into(), Some(json!(30)))],
        )
        .await
        .unwrap();
    macro_rules! retire_after_read {
        ($pool:expr) => {{
            let mut tx = $pool.begin().await.unwrap();
            let _: Option<i64> = sqlx::query_scalar(
                "SELECT retired_before FROM request_log_retention WHERE singleton = 1 FOR SHARE",
            )
            .fetch_one(&mut *tx)
            .await
            .unwrap();
            let mut retire = Box::pin(writer.prune_retained_logs(100));
            assert!(
                tokio::time::timeout(std::time::Duration::from_millis(100), &mut retire)
                    .await
                    .is_err()
            );
            tx.commit().await.unwrap();
            retire.await.unwrap();
        }};
    }
    match &reader.pool {
        NetworkPool::Postgres(pool) => retire_after_read!(pool),
        NetworkPool::Mysql(pool) => retire_after_read!(pool),
    }
    assert!(logs.list(&query).await.unwrap().is_empty());
    assert!(writer_logs.drop_retired_segments().await.unwrap() > 0);
    assert_eq!(writer_logs.drop_retired_segments().await.unwrap(), 0);
    writer_logs.insert(&[old]).await.unwrap();
    assert!(logs.list(&query).await.unwrap().is_empty());
    let spend = logs
        .spend(0, 3_600_000, SpendBy::Model, SpendScope::Account(-9100))
        .await
        .unwrap();
    assert!(
        spend
            .iter()
            .any(|row| row.model.as_deref() == Some("native-retired-week")
                && row.totals.requests == 2)
    );
    writer_logs.reclaim_legacy_rows().await.unwrap();
    writer_logs.reclaim_legacy_rows().await.unwrap();
    let legacy_count: i64 = match &reader.pool {
        NetworkPool::Postgres(pool) => sqlx::query_scalar("SELECT COUNT(*) FROM request_logs")
            .fetch_one(pool)
            .await
            .unwrap(),
        NetworkPool::Mysql(pool) => sqlx::query_scalar("SELECT COUNT(*) FROM request_logs")
            .fetch_one(pool)
            .await
            .unwrap(),
    };
    assert_eq!(legacy_count, 0);
}

async fn check_weekly_segments(writer: &NetworkStore, reader: &NetworkStore) {
    let writer = writer.request_logs();
    let reader_logs = reader.request_logs();
    // Sunday night UTC, then Monday at the end of that week.
    let boundary = 4 * 86_400_000;
    let (a, b) = tokio::join!(
        writer.prepare_weekly_segments(boundary - 1),
        reader_logs.prepare_weekly_segments(boundary - 1)
    );
    a.unwrap();
    b.unwrap();
    reader_logs.prepare_weekly_segments(boundary).await.unwrap();
    macro_rules! tables {
        ($pool:expr) => {
            sqlx::query_scalar::<_, String>(
                "SELECT table_name FROM log_segments ORDER BY starts_at",
            )
            .fetch_all($pool)
            .await
            .unwrap()
        };
    }
    let names = match &reader.pool {
        NetworkPool::Postgres(pool) => tables!(pool),
        NetworkPool::Mysql(pool) => tables!(pool),
    };
    assert_eq!(
        names,
        [
            "request_logs_19691229",
            "request_logs_19700105",
            "request_logs_19700112"
        ]
    );
}

async fn check_pricing(writer: &GatewayStore, reader: &GatewayStore) {
    use crate::{Extras, Price, PriceTier, ServiceTier, ServiceTierPrice};

    let local = writer.pricing();
    let peer = reader.pricing();
    let tier = PriceTier {
        above_tokens: 128_000,
        input: 4_000_000,
        output: 8_000_000,
        cache_read: None,
        cache_write: Some(50),
        cache_write_long: Some(100),
        extras: Extras::default(),
    };
    let name = format!("native-price-{}", uuid::Uuid::now_v7());
    let first = Price {
        model: name.clone(),
        input: 2_000_000,
        output: 9_000_000,
        cache_read: Some(200),
        cache_write: Some(400),
        cache_write_long: Some(600),
        per_request: 1,
        tiers: vec![tier.clone()],
        service_tiers: vec![ServiceTierPrice {
            tier: ServiceTier::Priority,
            input: 3_000_000,
            output: 12_000_000,
            cache_read: None,
            cache_write: None,
            cache_write_long: Some(700),
            extras: Extras {
                reasoning: Some(21),
                ..Extras::default()
            },
            tiers: vec![tier],
        }],
        fast_ratio: Some(1_200_000),
        extras: Extras {
            input_audio: Some(10),
            output_audio: Some(20),
            cache_read_audio: Some(30),
            reasoning: Some(40),
            input_image: Some(50),
            output_image: Some(60),
            cache_read_image: Some(70),
        },
        web_search: Some(55),
        web_search_per_request: true,
        off_peak: None,
    };
    let before = reader.runtime_versions(false).await.unwrap().0;
    local.set_price(&first).await.unwrap();
    assert!(reader.runtime_versions(false).await.unwrap().0 > before);
    assert!(peer.prices().await.unwrap().contains(&first));
    assert_eq!(
        reader.relay_billing().snapshot().await.unwrap().prices[&name],
        first
    );

    let second = Price {
        model: format!("{name}-second"),
        tiers: Vec::new(),
        ..first.clone()
    };
    let invalid = Price {
        per_request: -1,
        ..second.clone()
    };
    let replaced = Price {
        output: 950,
        tiers: Vec::new(),
        service_tiers: Vec::new(),
        fast_ratio: None,
        web_search: None,
        web_search_per_request: false,
        off_peak: None,
        ..first.clone()
    };
    assert!(matches!(
        local.set_prices(&[replaced.clone(), invalid]).await,
        Err(StoreError::Invalid(_))
    ));
    assert!(peer.prices().await.unwrap().contains(&first));

    let batch_a = [first.clone(), second.clone()];
    let different_second = Price {
        input: 720,
        service_tiers: Vec::new(),
        ..second.clone()
    };
    let batch_b = [different_second.clone(), replaced.clone()];
    let (left, right) = tokio::join!(
        Box::pin(local.set_prices(&batch_a)),
        Box::pin(peer.set_prices(&batch_b)),
    );
    assert_eq!(left.unwrap(), 2);
    assert_eq!(right.unwrap(), 2);
    let snapshot = reader.relay_billing().snapshot().await.unwrap();
    let matches_a = snapshot.prices[&name] == first && snapshot.prices[&second.model] == second;
    let matches_b =
        snapshot.prices[&name] == replaced && snapshot.prices[&second.model] == different_second;
    assert!(matches_a || matches_b);

    local.set_price(&replaced).await.unwrap();
    assert_eq!(
        reader.relay_billing().snapshot().await.unwrap().prices[&name],
        replaced
    );
    peer.delete_price(&name).await.unwrap();
    assert!(matches!(
        local.delete_price(&name).await,
        Err(StoreError::NotFound(_))
    ));
    // Recreating the deleted price cannot bring back any old tier rows.
    local.set_price(&replaced).await.unwrap();
    assert!(peer.prices().await.unwrap().contains(&replaced));
    peer.delete_price(&name).await.unwrap();
    peer.delete_price(&second.model).await.unwrap();

    let groups = writer.routing_groups();
    let group = groups.create(&name, None).await.unwrap();
    let before = reader.runtime_versions(false).await.unwrap().0;
    local.set_group_ratio(group, 925_000).await.unwrap();
    assert_eq!(
        reader
            .relay_billing()
            .snapshot()
            .await
            .unwrap()
            .group_ratios[&group],
        925_000
    );
    assert!(reader.runtime_versions(false).await.unwrap().0 > before);
    assert!(matches!(
        peer.set_group_ratio(group, -1).await,
        Err(StoreError::Invalid(_))
    ));
    groups.delete(&GroupRef::Id(group), true).await.unwrap();
    assert!(matches!(
        peer.set_group_ratio(group, 1).await,
        Err(StoreError::NotFound(_))
    ));
}

#[tokio::test]
async fn sqlite_pricing() {
    let store = crate::Store::in_memory(crate::SecretKey::generate().unwrap().0)
        .await
        .unwrap();
    let gateway = store.into();
    check_pricing(&gateway, &gateway).await;
}

async fn check_retention(writer: &NetworkStore, reader: &NetworkStore, upstream_id: i64) {
    let disabled = [
        ("log_retention_days".to_owned(), Some(json!(0))),
        ("audit_retention_days".to_owned(), Some(json!(0))),
    ];
    writer
        .settings()
        .set(SettingsScope::Platform, &disabled)
        .await
        .unwrap();
    let mut old = row(1, Some(-9101), "native-retention-model");
    old.upstream_id = Some(upstream_id);
    old.user_id = Some(-9100);
    let current = crate::RequestLogRecord {
        created_at: fastllm_core::clock::unix_millis(),
        ..old.clone()
    };
    writer
        .insert_request_logs(&[old.clone(), old, current])
        .await
        .unwrap();
    execute_fixture(
        writer,
        "INSERT INTO audit_log (created_at, actor, action, object_type)
         VALUES (1, 'cli', 'test', 'native-retention-fixture'),
                (2, 'cli', 'test', 'native-retention-fixture')",
    )
    .await;
    assert_eq!(reader.prune_retained_logs(1).await.unwrap(), (0, 0));

    let enabled = [
        ("log_retention_days".to_owned(), Some(json!(7))),
        ("audit_retention_days".to_owned(), Some(json!(7))),
    ];
    writer
        .settings()
        .set(SettingsScope::Platform, &enabled)
        .await
        .unwrap();
    assert_eq!(reader.prune_retained_logs(1).await.unwrap(), (1, 1));
    assert_eq!(reader.prune_retained_logs(1).await.unwrap(), (1, 1));
    assert_eq!(reader.prune_retained_logs(1).await.unwrap(), (0, 0));
    let logs = reader
        .list_request_logs(&LogQuery {
            model: vec!["native-retention-model".to_owned()],
            limit: 5,
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(logs.len(), 1);
    assert!(logs[0].created_at > 1);
}

async fn check_admission(writer: &NetworkStore, reader: &NetworkStore) {
    let writer = writer.relay_billing();
    let reader = reader.relay_billing();
    let billing = reader.snapshot().await.unwrap();
    let price = &billing.prices["native-model"];
    assert_eq!((price.input, price.output), (200, 300));
    assert_eq!(price.service_tiers[0].tiers[0].above_tokens, 8192);
    assert_eq!(billing.api_keys[&-9101].project, Some(-9100));

    let payer = Payer {
        user: -9100,
        org: None,
        member: None,
        project: Some(-9100),
        api_key: Some(-9101),
    };
    let ask = Ask {
        model: "native-model",
        speed_tier: Default::default(),
        tools: Default::default(),
        body_bytes: 100,
        max_output: Some(10),
        groups: &[-9100],
    };
    let check = |snapshot: &crate::BillingSnapshot, holds: [(i64, bool); 4]| {
        assert_eq!(snapshot.group_ratios[&-9100], 1_000_000);
        assert_eq!(snapshot.prices["native-model"].output, 300);
        assert_eq!(holds[1], (0, false));
        assert_eq!(holds[0], holds[2]);
        assert_eq!(holds[0], holds[3]);
        if holds[0].1 {
            assert_eq!(holds[0].0, 20);
            Err(Refusal::InFlight)
        } else {
            Ok(Some(20))
        }
    };
    let (first, second) = tokio::join!(
        writer.admit_request("native-admit-a", payer, ask, check),
        reader.admit_request("native-admit-b", payer, ask, check)
    );
    let id = match (first.unwrap(), second.unwrap()) {
        (Ok(_), Err(Refusal::InFlight)) => "native-admit-a",
        (Err(Refusal::InFlight), Ok(_)) => "native-admit-b",
        _ => panic!("exactly one replica should reserve the budget"),
    };
    assert!(reader.renew_request(id).await.unwrap());
    writer.release_request(id).await.unwrap();
    assert!(!reader.renew_request(id).await.unwrap());
}

async fn check_relay_billing(writer: &NetworkStore, reader: &NetworkStore) {
    let account = writer
        .accounts()
        .create_account("native-runtime-account", Role::User, AccountKind::Personal)
        .await
        .unwrap();
    writer
        .accounts()
        .adjust_balance(account, 400)
        .await
        .unwrap();
    let writer_billing = writer.relay_billing();
    let reader_billing = reader.relay_billing();
    let batch = Settlement {
        id: "native-runtime-settle".into(),
        by_account: [(account, 25)].into(),
        by_api_key: Default::default(),
        by_project: Default::default(),
        by_member: Default::default(),
        at: fastllm_core::clock::unix_secs(),
        tz: fastllm_core::ledger::utc(),
    };
    let (first, second) =
        tokio::join!(writer_billing.settle(&batch), reader_billing.settle(&batch));
    first.unwrap();
    second.unwrap();
    assert_eq!(
        reader_billing.snapshot().await.unwrap().accounts[&account].balance,
        375
    );
    assert_eq!(reader.accounts().user(account).await.unwrap().spent, 25);

    execute_fixture(
        writer,
        "INSERT INTO settlements (id, applied_at) VALUES ('native-runtime-stale', 1);
         INSERT INTO relay_idempotency (api_key_id, key_hash, owner, expires_at)
           VALUES (-9101, 'native-expired-key', 'native-runtime-stale', 1);
         INSERT INTO relay_reconciliation (operation_id, hour, model, user_id, recovered_at)
           VALUES ('native-runtime-stale', 0, 'native-model', -9100, 1);",
    )
    .await;
    reader_billing.prune_settlements().await.unwrap();
    reader_billing.prune_idempotency().await.unwrap();

    macro_rules! counts {
        ($pool:ident) => {
            sqlx::query_as(
                "SELECT
                    (SELECT count(*) FROM settlements WHERE id = 'native-runtime-stale'),
                    (SELECT count(*) FROM relay_idempotency WHERE key_hash = 'native-expired-key'),
                    (SELECT count(*) FROM relay_reconciliation WHERE operation_id = 'native-runtime-stale'),
                    (SELECT count(*) FROM settlements WHERE id = 'native-runtime-settle'),
                    (SELECT count(*) FROM request_logs WHERE operation_id = 'native-runtime-settle')",
            ).fetch_one($pool).await.unwrap()
        };
    }
    let counts: (i64, i64, i64, i64, i64) = match &reader.pool {
        NetworkPool::Postgres(pool) => counts!(pool),
        NetworkPool::Mysql(pool) => counts!(pool),
    };
    assert_eq!(counts, (0, 0, 0, 1, 0));
    assert!(
        reader_billing
            .was_dispatched(-9101, "fixture-hash")
            .await
            .unwrap()
    );
    reader_billing.settle(&batch).await.unwrap();
    assert_eq!(writer.accounts().user(account).await.unwrap().spent, 25);
}

async fn check_log_reports(writer: &NetworkStore, reader: &NetworkStore, upstream: i64) {
    let account = writer
        .accounts()
        .create_account("native-report%_account", Role::User, AccountKind::Personal)
        .await
        .unwrap();
    let model = "native-log-report";
    let day = 86_400_000;
    let midnight = (fastllm_core::clock::unix_millis().div_euclid(day) + 2) * day;
    let first = midnight - 30 * 60_000;
    let second = midnight + 30 * 60_000;
    let mut older = row(first, Some(-9101), model);
    older.user_id = Some(account);
    older.upstream_id = Some(upstream);
    older.project_id = Some(-9100);
    older.org_id = Some(-9100);
    older.first_byte_ms = Some(10);
    older.duration_ms = 40;
    older.cost = Some(42);
    older.request_id = Some("native-report-old".into());
    let newer = crate::RequestLogRecord {
        created_at: second,
        first_byte_ms: Some(21),
        duration_ms: 100,
        status: 502,
        cost: Some(58),
        request_id: Some("native-report-new".into()),
        ..older.clone()
    };
    writer.request_logs().insert(&[older, newer]).await.unwrap();
    let logs = reader.request_logs();

    let query = LogQuery {
        account_id: vec![account],
        status: vec![502],
        failed: Some(true),
        since_ms: Some(first),
        limit: 1,
        ..Default::default()
    };
    assert_eq!(
        logs.list(&query).await.unwrap()[0].request_id.as_deref(),
        Some("native-report-new")
    );
    let mut facets = logs.facets(&query).await.unwrap();
    facets.sort_by_key(|row| row.status);
    assert_eq!(
        facets
            .iter()
            .map(|row| (row.status, row.count))
            .collect::<Vec<_>>(),
        [(200, 1), (502, 1)]
    );
    let accounts = logs
        .accounts(Some(first), Some(second), Some("%_account"), 0, 10)
        .await
        .unwrap();
    assert_eq!(accounts.len(), 1);
    assert_eq!((accounts[0].id, accounts[0].requests), (account, 1));

    let subject = UsageSubject::Account(account);
    let totals = logs.usage_by_model(first, Some(subject)).await.unwrap();
    assert_eq!(
        (totals[0].requests, totals[0].failed, totals[0].cost),
        (2, 1, 100)
    );
    let usage = logs
        .usage_report(subject, first, 8 * 3600, 2)
        .await
        .unwrap();
    assert_eq!(usage.models, totals);
    assert_eq!(usage.days.len(), 1);
    assert_eq!(
        usage.days[0].day,
        chrono::DateTime::from_timestamp_millis(midnight)
            .unwrap()
            .date_naive()
            .to_string()
    );
    assert_eq!(
        (usage.overall.first_byte_p50, usage.overall.first_byte_p95),
        (Some(10), Some(21))
    );
    assert_eq!(usage.overall.duration_p95, Some(100));
    let daily = logs.daily_usage(first, 0, Some(account)).await.unwrap();
    assert_eq!(
        daily.iter().map(|row| row.requests).collect::<Vec<_>>(),
        [1, 1]
    );
    let upstreams = logs.usage_by_upstream(first).await.unwrap();
    assert_eq!(upstreams[0].avg_first_byte_ms, Some(16));
    assert_eq!(upstreams[0].last_used_at, second);
    let upstream_models = logs.usage_by_upstream_model(first).await.unwrap();
    assert_eq!(
        (upstream_models[0].last_status, upstream_models[0].last_ok),
        (502, false)
    );
    assert_eq!(logs.usage_by_api_key(first).await.unwrap()[0].cost, 100);
    assert!(
        logs.usage_by_group(first)
            .await
            .unwrap()
            .iter()
            .any(|row| row.group_id == -9100
                && row.requests == 2
                && row.failed == 1
                && row.cost == 100)
    );
    let spend = logs
        .spend(
            first,
            second + 1,
            SpendBy::Project,
            SpendScope::Organization(-9100),
        )
        .await
        .unwrap();
    assert_eq!((spend[0].id, spend[0].totals.cost), (Some(-9100), 100));
    let spend = logs
        .spend(first, second, SpendBy::Model, SpendScope::Account(account))
        .await
        .unwrap();
    assert_eq!(
        (spend[0].model.as_deref(), spend[0].totals.cost),
        (Some(model), 42)
    );

    let writer_logs = writer.request_logs();
    let (first_copy, second_copy) = tokio::join!(
        writer_logs.backfill_weekly_segments(),
        logs.backfill_weekly_segments()
    );
    let rows = first_copy.unwrap();
    assert!(rows >= 2);
    assert_eq!(second_copy.unwrap(), rows);

    assert_eq!(writer_logs.activate_weekly_segments().await.unwrap(), rows);
    let old_page = logs.list(&query).await.unwrap();
    assert_eq!(old_page[0].request_id.as_deref(), Some("native-report-new"));
    let partial = logs
        .spend(first, second, SpendBy::Model, SpendScope::Account(account))
        .await
        .unwrap();
    assert_eq!(partial[0].totals.cost, 42);
    assert_eq!(
        logs.usage_report(subject, first, 8 * 3600, 2)
            .await
            .unwrap()
            .models,
        totals
    );
    assert_eq!(
        logs.facets(&LogQuery {
            account_id: vec![account],
            ..Default::default()
        })
        .await
        .unwrap()
        .len(),
        2
    );
    let mut add = row(second + 1, Some(-9101), "native-weekly-write");
    add.user_id = Some(account);
    writer_logs.insert(&[add]).await.unwrap();
    let page = logs
        .list(&LogQuery {
            account_id: vec![account],
            before_id: None,
            limit: 1,
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(page[0].model, "native-weekly-write");
    assert!(page[0].id > old_page[0].id);
    let older_page = logs
        .list(&LogQuery {
            before_id: Some(page[0].id),
            ..query.clone()
        })
        .await
        .unwrap();
    assert_eq!(older_page, old_page);
    assert!(logs.prune(second + 1, 100).await.unwrap() >= 2);
    assert!(logs.list(&query).await.unwrap().is_empty());
    let spend = logs
        .spend(
            midnight - 3_600_000,
            midnight + 3_600_000,
            SpendBy::Project,
            SpendScope::Organization(-9100),
        )
        .await
        .unwrap();
    assert_eq!((spend[0].id, spend[0].totals.cost), (Some(-9100), 100));
    assert_eq!(
        logs.daily_usage(first, 8 * 3600, Some(account))
            .await
            .unwrap()
            .iter()
            .map(|day| day.requests)
            .sum::<u64>(),
        3
    );
}

async fn check_request_writes(writer: &NetworkStore, reader: &NetworkStore, upstream_id: i64) {
    execute_fixture(
        writer,
        "INSERT INTO billing_holds (id, account_id, api_key_id, amount, expires_at)
         VALUES ('native-settlement', -9100, -9101, 20, 1700000000)",
    )
    .await;
    let mut request = row(
        1_700_000_000_000,
        Some(-9101),
        "native-snapshot-logged-model",
    );
    request.upstream_id = Some(upstream_id);
    request.user_id = Some(-9100);
    request.cost = Some(20);
    request.request_id = Some("native-filter-request".to_owned());

    let batch = Settlement {
        id: "native-settlement".to_owned(),
        by_account: [(-9100, 20)].into(),
        by_api_key: [(-9101, 20)].into(),
        by_project: [(-9100, 20)].into(),
        by_member: Default::default(),
        at: 1_700_000_000,
        tz: fastllm_core::ledger::utc(),
    };
    let left = [(&batch, &request)];
    let right = [(&batch, &request)];
    let (first, replay) = tokio::join!(
        writer.settle_requests(&left),
        reader.settle_requests(&right)
    );
    first.unwrap();
    replay.unwrap();
    writer
        .insert_request_logs(std::slice::from_ref(&request))
        .await
        .unwrap();

    let mut filter = LogQuery {
        model: vec![request.model.clone(), "absent-model".to_owned()],
        account_id: vec![-9100, -9999],
        api_key_id: Some(-9101),
        upstream_id: Some(upstream_id),
        status: vec![200, 503],
        request_id: request.request_id.clone(),
        since_ms: Some(request.created_at),
        until_ms: Some(request.created_at + 1),
        failed: Some(false),
        limit: 1,
        ..Default::default()
    };
    let newest = reader.list_request_logs(&filter).await.unwrap();
    assert_eq!(newest.len(), 1);
    assert_eq!(newest[0].request_id, request.request_id);
    assert_eq!(newest[0].input_tokens, request.input_tokens);
    filter.before_id = Some(newest[0].id);
    let previous = reader.list_request_logs(&filter).await.unwrap();
    assert_eq!(previous.len(), 1);
    assert!(previous[0].id < newest[0].id);
    filter.model = vec![request.model.to_uppercase()];
    assert!(reader.list_request_logs(&filter).await.unwrap().is_empty());

    // A receipt and charge both roll back when the operation log conflicts.
    execute_fixture(
        writer,
        "UPDATE request_logs SET operation_id = 'native-conflict'
         WHERE model = 'native-snapshot-logged-model' AND operation_id IS NULL",
    )
    .await;
    let conflict = Settlement {
        id: "native-conflict".to_owned(),
        ..batch.clone()
    };
    assert!(
        reader
            .settle_requests(&[(&conflict, &request)])
            .await
            .is_err()
    );

    macro_rules! assert_writes {
        ($pool:ident) => {
            let spent: (i64, i64) =
                sqlx::query_as("SELECT balance, spent FROM users WHERE id = -9100")
                    .fetch_one($pool)
                    .await
                    .unwrap();
            assert_eq!(spent, (-20, 20));
            let hourly: (i64, i64) = sqlx::query_as(
                "SELECT requests, cost FROM hourly_usage
                 WHERE model = 'native-snapshot-logged-model' AND user_id = -9100",
            )
            .fetch_one($pool)
            .await
            .unwrap();
            assert_eq!(hourly, (2, 40));
            for statement in [
                "SELECT count(*) FROM billing_holds WHERE id = 'native-settlement'",
                "SELECT count(*) FROM settlements WHERE id = 'native-conflict'",
            ] {
                let count: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(statement))
                    .fetch_one($pool)
                    .await
                    .unwrap();
                assert_eq!(count, 0);
            }
            let logs: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM request_logs WHERE model = 'native-snapshot-logged-model'",
            )
            .fetch_one($pool)
            .await
            .unwrap();
            assert_eq!(logs, 2);
        };
    }
    match &reader.pool {
        NetworkPool::Postgres(pool) => {
            assert_writes!(pool);
        }
        NetworkPool::Mysql(pool) => {
            assert_writes!(pool);
        }
    }
}

async fn check_recovery(writer: &NetworkStore, reader: &NetworkStore, upstream_id: i64) {
    execute_fixture(
        writer,
        "INSERT INTO billing_holds (id, account_id, api_key_id, amount, expires_at)
         VALUES ('native-recover', -9100, -9101, 10, 4102444800),
                ('native-duplicate', -9100, -9101, 10, 4102444800)",
    )
    .await;
    let mut log = row(1_700_000_000_000, Some(-9101), "native-recovery-model");
    log.user_id = Some(-9100);
    log.upstream_id = Some(upstream_id);
    let placeholder = crate::RequestLogRecord {
        status: 499,
        outcome: crate::Outcome::ClientGone,
        input_tokens: 0,
        output_tokens: 0,
        cache_read_tokens: 0,
        cache_write_tokens: 0,
        reasoning_tokens: 0,
        cost: None,
        ..log.clone()
    };
    let write_billing = writer.relay_billing();
    let read_billing = reader.relay_billing();
    let hash = "fixture-hash";
    assert!(!read_billing.was_dispatched(-9101, hash).await.unwrap());
    assert!(
        write_billing
            .note_upstream_attempt("native-recover", Some(hash), &placeholder)
            .await
            .unwrap()
    );
    assert!(read_billing.was_dispatched(-9101, hash).await.unwrap());
    assert!(
        !read_billing
            .note_upstream_attempt("native-duplicate", Some(hash), &placeholder)
            .await
            .unwrap()
    );
    write_billing
        .release_request("native-recover")
        .await
        .unwrap();
    execute_fixture(writer,
        "UPDATE billing_holds SET expires_at = 1 WHERE id IN ('native-recover', 'native-duplicate')"
    ).await;
    let (first, second) = tokio::join!(
        write_billing.recover_request_holds(),
        read_billing.recover_request_holds()
    );
    assert_eq!(first.unwrap() + second.unwrap(), 1);

    macro_rules! log_details {
        ($pool:ident) => {
            sqlx::query_as(
                "SELECT id, status FROM request_logs WHERE operation_id = 'native-recover'",
            )
            .fetch_one($pool)
            .await
            .unwrap()
        };
    }
    let placeholder: (i64, i64) = match &reader.pool {
        NetworkPool::Postgres(pool) => log_details!(pool),
        NetworkPool::Mysql(pool) => log_details!(pool),
    };
    assert_eq!(placeholder.1, 499);
    let batch = Settlement {
        id: "native-recover".to_owned(),
        by_account: [(-9100, 10)].into(),
        by_api_key: [(-9101, 10)].into(),
        by_project: Default::default(),
        by_member: Default::default(),
        at: 1_700_000_000,
        tz: fastllm_core::ledger::utc(),
    };
    log.cost = Some(10);
    read_billing.settle_request(&batch, &log).await.unwrap();

    macro_rules! assert_recovered {
        ($pool:ident) => {
            let completed: (i64, i64) = log_details!($pool);
            assert_eq!(completed, (placeholder.0, 200));
            let hourly: (i64, i64, i64) = sqlx::query_as(
                "SELECT requests, failed, cost FROM hourly_usage
                 WHERE model = 'native-recovery-model' AND user_id = -9100",
            )
            .fetch_one($pool)
            .await
            .unwrap();
            assert_eq!(hourly, (1, 0, 10));
            let spend: (i64, i64, i64) = sqlx::query_as(
                "SELECT requests, failed, cost FROM request_spend_hourly
                 WHERE model = 'native-recovery-model' AND user_id = -9100",
            )
            .fetch_one($pool)
            .await
            .unwrap();
            assert_eq!(spend, (1, 0, 10));
        };
    }
    match &writer.pool {
        NetworkPool::Postgres(pool) => {
            assert_recovered!(pool);
        }
        NetworkPool::Mysql(pool) => {
            assert_recovered!(pool);
        }
    }
}
