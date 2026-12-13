//! Purchased API credit and its allocation to durable request holds.

use chrono::{Offset, Utc};
use sqlx::{FromRow, QueryBuilder};

use super::Accounts;
use crate::{StoreError, repository::with_db};

#[derive(Debug, FromRow)]
pub struct UsagePass {
    pub id: String,
    pub name: String,
    pub credit_amount: i64,
    pub remaining: i64,
    pub wallet_fallback: bool,
    pub expires_at: i64,
    pub starts_at: i64,
    pub quota_reset: Option<String>,
    #[sqlx(skip)]
    pub next_reset_at: Option<i64>,
}

pub(crate) const FIELDS: &str =
    "id, name, credit_amount, remaining, wallet_fallback, expires_at, starts_at, quota_reset";

impl UsagePass {
    pub(crate) fn window(&mut self, now: i64) -> Option<i64> {
        let period = self
            .quota_reset
            .as_deref()
            .and_then(crate::Period::from_name)?;
        if now < self.starts_at || now >= self.expires_at {
            return None;
        }
        let utc = Utc.fix();
        let end = period.end(now, utc);
        self.next_reset_at = (end < self.expires_at).then_some(end);
        Some(period.start(now, utc).max(self.starts_at))
    }
}

macro_rules! window_remaining {
    ($db:ty, $conn:expr, $pass:expr, $window:expr, $lock:expr) => {{
        let mut query = sqlx::QueryBuilder::<$db>::new(
            "SELECT remaining FROM usage_pass_windows WHERE pass_id = ",
        );
        query
            .push_bind($pass)
            .push(" AND window_start = ")
            .push_bind($window)
            .push($lock)
            .build_query_scalar::<i64>()
            .fetch_optional($conn)
            .await?
    }};
}

macro_rules! active_pass {
    ($db:ty, $tx:ident, $dialect:expr, $snapshot:ident, $account:expr) => {{
        let now = $crate::repository::database_seconds!($db, &mut *$tx, $dialect);
        let mut query = sqlx::QueryBuilder::<$db>::new("SELECT ");
        let passes = query
            .push($crate::billing::usage_passes::FIELDS)
            .push(" FROM usage_passes WHERE account_id = ")
            .push_bind($account)
            .push(" AND expires_at > ")
            .push_bind(now)
            .push(" AND starts_at <= ")
            .push_bind(now)
            .push(" ORDER BY expires_at, id")
            .push($dialect.for_update())
            .build_query_as::<$crate::UsagePass>()
            .fetch_all(&mut *$tx)
            .await?;
        let mut selected = None;
        for mut pass in passes {
            let window = pass.window(now);
            if let Some(start) = window {
                pass.remaining = $crate::billing::usage_passes::window_remaining!(
                    $db,
                    &mut *$tx,
                    &pass.id,
                    start,
                    $dialect.for_update()
                )
                .unwrap_or(pass.credit_amount);
            }
            if pass.remaining > 0 {
                selected = Some((pass, window));
                break;
            }
            if selected.is_none() {
                selected = Some((pass, window));
            }
        }
        if let Some((ref pass, _)) = selected
            && let Some(account) = $snapshot.accounts.get_mut(&$account)
        {
            $snapshot.uses_timed_credit = true;
            if !pass.wallet_fallback {
                account.billing = $crate::BillingMode::Prepaid;
                account.balance = pass.remaining;
            } else if account.billing == $crate::BillingMode::Prepaid {
                account.balance = account.balance.max(0).saturating_add(pass.remaining);
            }
        }
        selected
    }};
}

macro_rules! account_funding_held {
    ($db:ty, $tx:ident, $dialect:expr, $pass:ident, $held:expr, $account:expr) => {{
        let held = $held;
        if held == 0 {
            0
        } else {
            let mut query = sqlx::QueryBuilder::<$db>::new(
                "SELECT f.amount FROM usage_pass_holds f JOIN billing_holds h ON h.id = f.request_id WHERE h.account_id = ",
            );
            query.push_bind($account).push(" AND h.expires_at > ").push($dialect.unix_seconds());
            let strict = if let Some((ref pass, window)) = $pass {
                if pass.wallet_fallback {
                    query.push(" AND (f.pass_id <> ").push_bind(&pass.id)
                        .push(" OR f.window_start <> ").push_bind(window.unwrap_or_default()).push(")");
                } else {
                    query.push(" AND f.pass_id = ").push_bind(&pass.id)
                        .push(" AND f.window_start = ").push_bind(window.unwrap_or_default());
                }
                !pass.wallet_fallback
            } else {
                false
            };
            let grant_holds = query.build_query_scalar::<i64>().fetch_all(&mut *$tx).await?
                .into_iter().fold(0_i64, i64::saturating_add);
            if strict { grant_holds } else { held.saturating_sub(grant_holds).max(0) }
        }
    }};
}

macro_rules! reserve_pass {
    ($db:ty, $tx:ident, $dialect:expr, $pass:ident, $amount:ident, $id:expr) => {{
        if let Some((ref pass, window)) = $pass {
            let mut query = sqlx::QueryBuilder::<$db>::new(
                "SELECT f.amount FROM usage_pass_holds f JOIN billing_holds h ON h.id = f.request_id WHERE f.pass_id = ",
            );
            let used = query
                .push_bind(&pass.id)
                .push(" AND f.window_start = ").push_bind(window.unwrap_or_default())
                .push(" AND h.expires_at > ")
                .push($dialect.unix_seconds())
                .build_query_scalar::<i64>()
                .fetch_all(&mut *$tx)
                .await?
                .into_iter()
                .fold(0_i64, i64::saturating_add);
            let available = pass.remaining.saturating_sub(used).max(0);
            let estimate = $amount.unwrap_or(0);
            if !pass.wallet_fallback && estimate > available {
                return Ok(Err(fastllm_core::ledger::Refusal::TimedCredit));
            }
            if let Some(start) = window
                && $crate::billing::usage_passes::window_remaining!(
                    $db, &mut *$tx, &pass.id, start, $dialect.for_update()
                ).is_none()
            {
                let mut insert = sqlx::QueryBuilder::<$db>::new(
                    "INSERT INTO usage_pass_windows (pass_id, window_start, remaining) ",
                );
                insert.push_values([()], |mut row, ()| {
                    row.push_bind(&pass.id).push_bind(start).push_bind(pass.credit_amount);
                }).build().execute(&mut *$tx).await?;
            }
            let mut insert = sqlx::QueryBuilder::<$db>::new(
                "INSERT INTO usage_pass_holds (request_id, pass_id, amount, wallet_fallback, created_at, window_start) ",
            );
            insert.push_values([()], |mut row, ()| {
                row.push_bind($id)
                    .push_bind(&pass.id)
                    .push_bind(estimate.min(available))
                    .push_bind(pass.wallet_fallback)
                    .push($dialect.unix_seconds())
                    .push_bind(window.unwrap_or_default());
            }).build().execute(&mut *$tx).await?;
        }
    }};
}

macro_rules! charge_pass {
    ($db:ty, $conn:expr, $dialect:expr, $id:expr, $account:expr, $amount:expr) => {{
        let amount: i64 = $amount;
        let mut query = sqlx::QueryBuilder::<$db>::new(
            "SELECT p.id, p.remaining, f.wallet_fallback, p.quota_reset, f.window_start FROM usage_pass_holds f
             JOIN usage_passes p ON p.id = f.pass_id WHERE f.request_id = ",
        );
        if let Some((id, mut remaining, fallback, period, window)) = query
            .push_bind($id)
            .push(" AND p.account_id = ")
            .push_bind($account)
            .push($dialect.for_update())
            .build_query_as::<(String, i64, bool, Option<String>, i64)>()
            .fetch_optional($conn)
            .await?
        {
            if period.is_some() {
                remaining = $crate::billing::usage_passes::window_remaining!(
                    $db, $conn, &id, window, $dialect.for_update()
                ).unwrap_or_default();
            }
            // Late results and underestimated requests may only use
            // what remains after funding other live reservations.
            let mut held = sqlx::QueryBuilder::<$db>::new(
                "SELECT f.amount FROM usage_pass_holds f JOIN billing_holds h ON h.id = f.request_id WHERE f.pass_id = ",
            );
            let other = held.push_bind(&id)
                .push(" AND f.window_start = ").push_bind(window)
                .push(" AND f.request_id <> ").push_bind($id)
                .push(" AND h.expires_at > ").push($dialect.unix_seconds())
                .push($dialect.for_update()).build_query_scalar::<i64>()
                .fetch_all($conn).await?.into_iter().fold(0_i64, i64::saturating_add);
            let applied = amount.min(remaining.saturating_sub(other)).max(0);
            if applied > 0 {
                let mut debit = if period.is_some() {
                    let mut query = sqlx::QueryBuilder::<$db>::new(
                        "UPDATE usage_pass_windows SET remaining = remaining - ",
                    );
                    query.push_bind(applied).push(" WHERE pass_id = ").push_bind(id)
                        .push(" AND window_start = ").push_bind(window);
                    query
                } else {
                    let mut query = sqlx::QueryBuilder::<$db>::new(
                        "UPDATE usage_passes SET remaining = remaining - ",
                    );
                    query.push_bind(applied).push(" WHERE id = ").push_bind(id);
                    query
                };
                debit.build().execute($conn).await?;
            }
            if fallback { amount - applied } else { 0 }
        } else {
            amount
        }
    }};
}

macro_rules! remove_pass_hold {
    ($db:ty, $conn:expr, $id:expr) => {{
        let mut query =
            sqlx::QueryBuilder::<$db>::new("DELETE FROM usage_pass_holds WHERE request_id = ");
        query.push_bind($id).build().execute($conn).await?;
    }};
}

pub(crate) use {
    account_funding_held, active_pass, charge_pass, remove_pass_hold, reserve_pass,
    window_remaining,
};

impl Accounts {
    /// Returns recent passes, including expired credit for account records.
    pub async fn usage_passes(&self, account: i64) -> Result<Vec<UsagePass>, StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let now = crate::repository::database_seconds!(Db, &mut *conn, dialect);
            let mut query = QueryBuilder::<Db>::new("SELECT ");
            let mut passes: Vec<UsagePass> = query
                .push(FIELDS)
                .push(" FROM usage_passes WHERE account_id = ")
                .push_bind(account)
                .push(" ORDER BY expires_at DESC, id DESC LIMIT 100")
                .build_query_as()
                .fetch_all(&mut *conn)
                .await?;
            for pass in &mut passes {
                if let Some(start) = pass.window(now) {
                    pass.remaining = window_remaining!(Db, &mut *conn, &pass.id, start, "")
                        .unwrap_or(pass.credit_amount);
                }
            }
            Ok(passes)
        })
    }

    /// Keeps pass-aware billing enabled if Checkout is later switched off.
    pub async fn has_usage_passes(&self) -> Result<bool, StoreError> {
        with_db!(&self.pool, |Db, conn, _dialect| {
            Ok(
                sqlx::query_scalar::<Db, bool>("SELECT EXISTS(SELECT 1 FROM usage_passes)")
                    .fetch_one(&mut *conn)
                    .await?,
            )
        })
    }

    /// Cleans up funding metadata after the same replay period as settlements.
    pub async fn prune_usage_pass_holds(&self) -> Result<(), StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut query =
                QueryBuilder::<Db>::new("DELETE FROM usage_pass_holds WHERE created_at < ");
            query.push(dialect.unix_seconds()).push(" - ").push_bind(super::SETTLEMENTS_KEPT)
                .push(" AND NOT EXISTS (SELECT 1 FROM billing_holds h WHERE h.id = usage_pass_holds.request_id)")
                .build().execute(&mut *conn).await?;
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::request_logs::tests::row;
    use crate::{
        AccountKind, NetworkStore, PaymentProvider, PaymentSelection, PaymentState, PaymentUpdate,
        RelayBilling, RequestLogRecord, Role, SecretKey, Settlement, Store, TopUpPackageInput,
    };
    use fastllm_core::{
        clock::{unix_millis, unix_secs},
        ledger::{Ask, Refusal},
        reservation::Payer,
    };
    use uuid::Uuid;

    async fn purchase(
        accounts: &Accounts,
        account: i64,
        fallback: bool,
        reset: Option<&str>,
    ) -> String {
        let package = accounts
            .save_top_up_package(
                None,
                &TopUpPackageInput {
                    name: "Thirty days".into(),
                    price_cents: 50,
                    price_cny_cents: None,
                    credit_amount: 100,
                    enabled: true,
                    valid_days: Some(30),
                    wallet_fallback: Some(fallback),
                    quota_reset: reset.map(str::to_owned),
                    auto_renew: None,
                },
            )
            .await
            .unwrap();
        let order = accounts
            .open_payment_order(
                account,
                Uuid::now_v7(),
                PaymentSelection::Package {
                    id: &package.id,
                    revision: package.revision,
                },
            )
            .await
            .unwrap();
        let session = format!("cs_{}", order.id);
        for _ in 0..2 {
            accounts
                .apply_payment_update(PaymentUpdate {
                    order_id: &order.id,
                    is_package: true,
                    is_timed: true,
                    is_subscription: false,
                    provider: PaymentProvider::Stripe,
                    provider_reference: &session,
                    amount_cents: 50,
                    currency: "usd",
                    checkout_url: None,
                    state: PaymentState::Paid,
                })
                .await
                .unwrap();
        }
        order.id
    }

    async fn expire(accounts: &Accounts, pass: &str) -> Result<(), StoreError> {
        with_db!(&accounts.pool, |Db, conn, _dialect| {
            let mut query =
                QueryBuilder::<Db>::new("UPDATE usage_passes SET expires_at = 1 WHERE id = ");
            query.push_bind(pass).build().execute(&mut *conn).await?;
            Ok(())
        })
    }

    async fn admit(
        store: &RelayBilling,
        account: i64,
        id: &str,
        amount: i64,
    ) -> Result<bool, Refusal> {
        let payer = Payer {
            user: account,
            org: None,
            member: None,
            api_key: None,
            project: None,
        };
        let ask = Ask {
            model: "timed-model",
            speed_tier: Default::default(),
            tools: Default::default(),
            body_bytes: 0,
            max_output: Some(0),
            groups: &[],
        };
        store
            .admit_request(id, payer, ask, |_, _| Ok(Some(amount)))
            .await
            .unwrap()
            .map(|snapshot| snapshot.uses_timed_credit)
    }

    async fn settle(store: &RelayBilling, account: i64, id: &str, amount: i64) {
        let log = RequestLogRecord {
            user_id: Some(account),
            cost: Some(amount),
            ..row(unix_millis(), None, "timed-model")
        };
        let batch = Settlement {
            id: id.into(),
            by_account: [(account, amount)].into(),
            by_member: Default::default(),
            by_api_key: Default::default(),
            by_project: Default::default(),
            at: unix_secs(),
            tz: chrono::FixedOffset::east_opt(0).unwrap(),
        };
        store.settle_request(&batch, &log).await.unwrap();
    }

    async fn exercise(accounts: Accounts, a: RelayBilling, b: RelayBilling) {
        let account = accounts
            .create_account("timed-a", Role::User, AccountKind::Personal)
            .await
            .unwrap();
        accounts.adjust_balance(account, 100).await.unwrap();
        let pass = purchase(&accounts, account, false, None).await;
        assert_eq!(accounts.user(account).await.unwrap().balance, 100);
        let passes = accounts.usage_passes(account).await.unwrap();
        assert_eq!(passes.len(), 1);
        assert_eq!(passes[0].remaining, 100);
        let (one, two) = tokio::join!(
            admit(&a, account, "timed-a-1", 60),
            admit(&b, account, "timed-a-2", 60)
        );
        let winner = match (one, two) {
            (Ok(true), Err(Refusal::TimedCredit)) => "timed-a-1",
            (Err(Refusal::TimedCredit), Ok(true)) => "timed-a-2",
            other => panic!("expected exactly one reservation: {other:?}"),
        };
        assert!(admit(&b, account, "timed-a-3", 40).await.unwrap());
        expire(&accounts, &pass).await.unwrap();
        assert!(!admit(&b, account, "timed-a-4", 30).await.unwrap());
        settle(&a, account, winner, 80).await;
        settle(&a, account, winner, 80).await;
        assert_eq!(
            accounts.usage_passes(account).await.unwrap()[0].remaining,
            40
        );
        assert_eq!(accounts.user(account).await.unwrap().balance, 100);
        settle(&b, account, "timed-a-3", 40).await;
        settle(&b, account, "timed-a-4", 30).await;
        assert_eq!(
            accounts.usage_passes(account).await.unwrap()[0].remaining,
            0
        );
        assert_eq!(accounts.user(account).await.unwrap().balance, 70);

        let account = accounts
            .create_account("timed-b", Role::User, AccountKind::Personal)
            .await
            .unwrap();
        accounts.adjust_balance(account, 100).await.unwrap();
        purchase(&accounts, account, true, None).await;
        assert!(admit(&a, account, "timed-b-1", 130).await.unwrap());
        settle(&b, account, "timed-b-1", 130).await;
        assert_eq!(
            accounts.usage_passes(account).await.unwrap()[0].remaining,
            0
        );
        assert_eq!(accounts.user(account).await.unwrap().balance, 70);
    }

    async fn exercise_windows(
        accounts: &Accounts,
        a: &RelayBilling,
        b: &RelayBilling,
    ) -> Result<(), StoreError> {
        use chrono::{Offset, Utc};

        let account = accounts
            .create_account("periodic-credit", Role::User, AccountKind::Personal)
            .await
            .unwrap();
        let pass = purchase(accounts, account, false, Some("day")).await;
        let now = unix_secs();
        let midnight = crate::Period::Day.start(now, Utc.fix());
        let old = midnight - 86_400;
        assert!(admit(a, account, "periodic-old", 85).await.unwrap());
        // Move the grant's first window and its live hold to the preceding UTC day.
        with_db!(&accounts.pool, |Db, conn, _dialect| {
            for (table, column, value, key) in [
                ("usage_passes", "starts_at", old, "id"),
                ("usage_pass_windows", "window_start", old, "pass_id"),
                ("usage_pass_holds", "window_start", old, "pass_id"),
            ] {
                let mut query = QueryBuilder::<Db>::new(format!("UPDATE {table} SET {column} = "));
                query
                    .push_bind(value)
                    .push(format!(" WHERE {key} = "))
                    .push_bind(&pass)
                    .build()
                    .execute(&mut *conn)
                    .await?;
            }
            Ok::<_, StoreError>(())
        })?;
        let grant = accounts.usage_passes(account).await.unwrap().remove(0);
        assert_eq!(grant.next_reset_at, Some(midnight + 86_400));
        assert_eq!(grant.remaining, 100);
        assert!(admit(b, account, "periodic-new", 100).await.unwrap());
        settle(a, account, "periodic-old", 85).await;
        assert_eq!(
            accounts.usage_passes(account).await.unwrap()[0].remaining,
            100
        );
        settle(b, account, "periodic-new", 99).await;
        assert_eq!(
            accounts.usage_passes(account).await.unwrap()[0].remaining,
            1
        );
        with_db!(&accounts.pool, |Db, conn, _dialect| {
            assert_eq!(
                window_remaining!(Db, &mut *conn, &pass, old, "").unwrap(),
                15
            );
            Ok::<_, StoreError>(())
        })
    }

    #[test]
    fn monthly_credit_resets_at_the_utc_calendar_boundary() {
        let time = |date: &str| {
            chrono::DateTime::parse_from_rfc3339(date)
                .unwrap()
                .timestamp()
        };
        let first = time("2028-02-26T10:00:00Z");
        let reset = time("2028-03-01T00:00:00Z");
        let last = time("2028-03-26T10:00:00Z");
        let mut pass = super::UsagePass {
            id: String::new(),
            name: String::new(),
            credit_amount: 100,
            remaining: 100,
            wallet_fallback: false,
            expires_at: last,
            starts_at: first,
            quota_reset: Some("month".into()),
            next_reset_at: None,
        };
        assert_eq!(pass.window(first - 1), None);
        assert_eq!(pass.window(reset - 1), Some(first));
        assert_eq!(pass.next_reset_at, Some(reset));
        assert_eq!(pass.window(reset), Some(reset));
        assert_eq!(pass.next_reset_at, None);
        assert_eq!(pass.window(last), None);
    }

    #[tokio::test]
    async fn sqlite_timed_credit() {
        let store = Store::in_memory(SecretKey::generate().unwrap().0)
            .await
            .unwrap();
        exercise_windows(
            &store.accounts(),
            &store.relay_billing(),
            &store.relay_billing(),
        )
        .await
        .unwrap();
        exercise(
            store.accounts(),
            store.relay_billing(),
            store.relay_billing(),
        )
        .await;
    }

    async fn network(env: &str) {
        let url = std::env::var(env).unwrap();
        NetworkStore::migrate(&url).await.unwrap();
        let a = NetworkStore::open(&url).await.unwrap();
        let b = NetworkStore::open(&url).await.unwrap();
        exercise_windows(&a.accounts(), &a.relay_billing(), &b.relay_billing())
            .await
            .unwrap();
        exercise(a.accounts(), a.relay_billing(), b.relay_billing()).await;
    }

    #[tokio::test]
    #[ignore = "requires a disposable PostgreSQL database"]
    async fn postgres_timed_credit() {
        network("FASTLLM_TEST_POSTGRES_URL").await;
    }

    #[tokio::test]
    #[ignore = "requires a disposable MySQL database"]
    async fn mysql_timed_credit() {
        network("FASTLLM_TEST_MYSQL_URL").await;
    }
}
