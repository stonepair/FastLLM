//! Balance adjustments and single-use redemption, committed with the account balance.

use sqlx::{Connection, FromRow, QueryBuilder};
use uuid::Uuid;

use super::Accounts;
use crate::StoreError;
use crate::repository::{database_seconds, with_db, write_tx};
use crate::secret;

const CODE_PREFIX: &str = "fl-credit-";
const MAX_BATCH: u16 = 100;
const PAGE_SIZE: i64 = 100;

#[derive(Debug, Clone, FromRow)]
pub struct BalanceEntry {
    pub id: String,
    pub source: String,
    pub amount: i64,
    pub balance_after: i64,
    pub created_at: i64,
}

#[derive(Debug, Clone, FromRow)]
pub struct RedeemCode {
    pub id: String,
    pub hint: String,
    pub amount: i64,
    pub created_at: i64,
    pub expires_at: Option<i64>,
    pub revoked_at: Option<i64>,
    pub redeemed_at: Option<i64>,
    pub redeemed_by: Option<i64>,
}

pub struct IssuedRedeemCode {
    pub record: RedeemCode,
    pub secret: String,
}

impl std::fmt::Debug for IssuedRedeemCode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IssuedRedeemCode")
            .field("record", &self.record)
            .finish_non_exhaustive()
    }
}

const CODE_FIELDS: &str =
    "id, hint, amount, created_at, expires_at, revoked_at, redeemed_at, redeemed_by";

macro_rules! update_balance_in {
    ($db:ty, $tx:ident, $dialect:ident, $account:expr, $entry:ident, $enabled:expr) => {{
        let mut find = QueryBuilder::<$db>::new(
            "SELECT balance FROM users WHERE NOT platform AND id = ",
        );
        find.push_bind($account);
        if $enabled {
            find.push(" AND enabled");
        }
        let balance = find
            .push($dialect.for_update())
            .build_query_scalar::<i64>()
            .fetch_optional(&mut *$tx)
            .await?
            .ok_or_else(|| StoreError::NotFound(format!("account {}", $account)))?;
        let next = balance
            .checked_add($entry.amount)
            .ok_or_else(|| StoreError::Invalid("balance would exceed its supported range".into()))?;
        if next != balance {
            let mut update = QueryBuilder::<$db>::new("UPDATE users SET balance = ");
            update
                .push_bind(next)
                .push(" WHERE id = ")
                .push_bind($account)
                .build()
                .execute(&mut *$tx)
                .await?;
            let mut insert = QueryBuilder::<$db>::new(
                "INSERT INTO balance_entries (id, account_id, source, amount, balance_after, created_at) ",
            );
            insert
                .push_values([()], |mut row, ()| {
                    row.push_bind(&$entry.id)
                        .push_bind($account)
                        .push_bind(&$entry.source)
                        .push_bind($entry.amount)
                        .push_bind(next)
                        .push_bind($entry.created_at);
                })
                .build()
                .execute(&mut *$tx)
                .await?;
        }
        next
    }};
}

pub(super) use update_balance_in;

impl Accounts {
    pub(super) async fn record_manual_adjustment(
        &self,
        account: i64,
        amount: i64,
    ) -> Result<i64, StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            let entry = BalanceEntry {
                id: Uuid::now_v7().to_string(),
                source: "manual".into(),
                amount,
                balance_after: 0,
                created_at: database_seconds!(Db, &mut *tx, dialect),
            };
            let balance = update_balance_in!(Db, tx, dialect, account, entry, false);
            tx.commit().await?;
            Ok(balance)
        })
    }

    /// Returns the latest account balance adjustments, excluding usage charges.
    pub async fn balance_entries(&self, account: i64) -> Result<Vec<BalanceEntry>, StoreError> {
        with_db!(&self.pool, |Db, conn, _dialect| {
            let mut query = QueryBuilder::<Db>::new(
                "SELECT id, source, amount, balance_after, created_at FROM balance_entries WHERE account_id = ",
            );
            Ok(query
                .push_bind(account)
                .push(" ORDER BY sequence DESC LIMIT ")
                .push_bind(PAGE_SIZE)
                .build_query_as()
                .fetch_all(&mut *conn)
                .await?)
        })
    }

    /// Issues a batch of codes. The raw codes are returned only on issuance.
    pub async fn issue_redeem_codes(
        &self,
        amount: i64,
        count: u16,
        expires_at: Option<i64>,
    ) -> Result<Vec<IssuedRedeemCode>, StoreError> {
        if amount <= 0 || !(1..=MAX_BATCH).contains(&count) {
            return Err(StoreError::Invalid(
                "amount must be positive and count must be between 1 and 100".into(),
            ));
        }
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            let now = database_seconds!(Db, &mut *tx, dialect);
            if expires_at.is_some_and(|expires| expires <= now) {
                return Err(StoreError::Invalid("expiry must be in the future".into()));
            }
            let mut codes = Vec::with_capacity(usize::from(count));
            for _ in 0..count {
                let code = secret::generate_with(CODE_PREFIX)?;
                let record = RedeemCode {
                    id: Uuid::now_v7().to_string(),
                    hint: secret::hint_with(CODE_PREFIX, &code),
                    amount,
                    created_at: now,
                    expires_at,
                    revoked_at: None,
                    redeemed_at: None,
                    redeemed_by: None,
                };
                let digest = hex::encode(secret::hash(&code));
                let mut query = QueryBuilder::<Db>::new(
                    "INSERT INTO redeem_codes (id, code_hash, hint, amount, created_at, expires_at) ",
                );
                query
                    .push_values([()], |mut row, ()| {
                        row.push_bind(&record.id)
                            .push_bind(&digest)
                            .push_bind(&record.hint)
                            .push_bind(amount)
                            .push_bind(now)
                            .push_bind(expires_at);
                    })
                    .build()
                    .execute(&mut *tx)
                    .await?;
                codes.push(IssuedRedeemCode {
                    record,
                    secret: code,
                });
            }
            tx.commit().await?;
            Ok(codes)
        })
    }

    /// Lists the latest issued codes by hint and status.
    pub async fn redeem_codes(&self) -> Result<Vec<RedeemCode>, StoreError> {
        with_db!(&self.pool, |Db, conn, _dialect| {
            let mut query = QueryBuilder::<Db>::new("SELECT ");
            Ok(query
                .push(CODE_FIELDS)
                .push(" FROM redeem_codes ORDER BY created_at DESC, id DESC LIMIT ")
                .push_bind(PAGE_SIZE)
                .build_query_as()
                .fetch_all(&mut *conn)
                .await?)
        })
    }

    /// Revokes a code that has never been redeemed or revoked.
    pub async fn revoke_redeem_code(&self, id: &str) -> Result<bool, StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut query = QueryBuilder::<Db>::new("UPDATE redeem_codes SET revoked_at = ");
            Ok(query
                .push(dialect.unix_seconds())
                .push(" WHERE redeemed_at IS NULL AND revoked_at IS NULL AND id = ")
                .push_bind(id)
                .build()
                .execute(&mut *conn)
                .await?
                .rows_affected()
                != 0)
        })
    }

    /// Claims a code, credits its account and records the entry in one transaction.
    /// Replaying a successful redemption on the same account returns its original entry.
    pub async fn redeem_balance_code(
        &self,
        account: i64,
        code: &str,
    ) -> Result<BalanceEntry, StoreError> {
        let code = code.trim();
        if !code.strip_prefix(CODE_PREFIX).is_some_and(|random| {
            random.len() == secret::RANDOM_LEN && random.bytes().all(|b| b.is_ascii_alphanumeric())
        }) {
            return Err(StoreError::InvalidRedeemCode);
        }
        let digest = hex::encode(secret::hash(code));
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            let mut find = QueryBuilder::<Db>::new("SELECT ");
            let record: RedeemCode = find
                .push(CODE_FIELDS)
                .push(" FROM redeem_codes WHERE code_hash = ")
                .push_bind(&digest)
                .push(dialect.for_update())
                .build_query_as()
                .fetch_optional(&mut *tx)
                .await?
                .ok_or(StoreError::InvalidRedeemCode)?;
            if let Some(redeemed_by) = record.redeemed_by {
                if redeemed_by != account {
                    return Err(StoreError::InvalidRedeemCode);
                }
                let mut prior = QueryBuilder::<Db>::new(
                    "SELECT id, source, amount, balance_after, created_at FROM balance_entries WHERE id = ",
                );
                let entry = prior
                    .push_bind(&record.id)
                    .push(" AND account_id = ")
                    .push_bind(account)
                    .build_query_as()
                    .fetch_one(&mut *tx)
                    .await?;
                tx.commit().await?;
                return Ok(entry);
            }
            let now = database_seconds!(Db, &mut *tx, dialect);
            if record.revoked_at.is_some() || record.expires_at.is_some_and(|expiry| expiry <= now)
            {
                return Err(StoreError::InvalidRedeemCode);
            }
            let mut entry = BalanceEntry {
                id: record.id,
                source: "redeem_code".into(),
                amount: record.amount,
                balance_after: 0,
                created_at: now,
            };
            entry.balance_after = update_balance_in!(Db, tx, dialect, account, entry, true);
            let mut update = QueryBuilder::<Db>::new("UPDATE redeem_codes SET redeemed_at = ");
            update
                .push_bind(now)
                .push(", redeemed_by = ")
                .push_bind(account)
                .push(" WHERE id = ")
                .push_bind(&entry.id)
                .build()
                .execute(&mut *tx)
                .await?;
            tx.commit().await?;
            Ok(entry)
        })
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::{AccountKind, NetworkStore, Role, SecretKey, Store};

    async fn exercise_wallet(writer: Accounts, peer: Accounts) {
        let first = writer
            .create_account("wallet-first", Role::User, AccountKind::Personal)
            .await
            .unwrap();
        let second = writer
            .create_account("wallet-second", Role::User, AccountKind::Personal)
            .await
            .unwrap();
        assert_eq!(writer.adjust_balance(first, 17).await.unwrap(), 17);
        let mut issued = writer.issue_redeem_codes(200, 3, None).await.unwrap();
        let concurrent = issued.pop().unwrap();
        let (one, two) = tokio::join!(
            writer.redeem_balance_code(first, &concurrent.secret),
            peer.redeem_balance_code(first, &concurrent.secret),
        );
        assert_eq!(one.unwrap().id, two.unwrap().id);
        assert!(
            peer.redeem_balance_code(second, &concurrent.secret)
                .await
                .is_err()
        );
        let entries = peer.balance_entries(first).await.unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!((entries[0].amount, entries[0].balance_after), (200, 217));
        assert_eq!((entries[1].amount, entries[1].balance_after), (17, 17));
        assert!(
            !writer
                .revoke_redeem_code(&concurrent.record.id)
                .await
                .unwrap()
        );

        let revoked = issued.pop().unwrap();
        assert!(peer.revoke_redeem_code(&revoked.record.id).await.unwrap());
        assert!(
            writer
                .redeem_balance_code(first, &revoked.secret)
                .await
                .is_err()
        );

        let rollback = issued.pop().unwrap();
        assert_eq!(
            writer.adjust_balance(second, i64::MAX).await.unwrap(),
            i64::MAX
        );
        assert!(
            peer.redeem_balance_code(second, &rollback.secret)
                .await
                .is_err()
        );
        assert_eq!(writer.adjust_balance(second, -i64::MAX).await.unwrap(), 0);
        assert_eq!(
            peer.redeem_balance_code(second, &rollback.secret)
                .await
                .unwrap()
                .balance_after,
            200
        );
        assert!(writer.issue_redeem_codes(200, 1, Some(1)).await.is_err());
    }

    #[tokio::test]
    async fn sqlite_wallet() {
        let store = Store::in_memory(SecretKey::generate().unwrap().0)
            .await
            .unwrap();
        exercise_wallet(store.accounts(), store.accounts()).await;
    }

    async fn network_wallet(env: &str) {
        let url = std::env::var(env).unwrap();
        NetworkStore::migrate(&url).await.unwrap();
        let a = NetworkStore::open(&url).await.unwrap();
        let b = NetworkStore::open(&url).await.unwrap();
        exercise_wallet(a.accounts(), b.accounts()).await;
    }

    #[tokio::test]
    #[ignore = "requires a disposable PostgreSQL database"]
    async fn postgres_wallet() {
        network_wallet("FASTLLM_TEST_POSTGRES_URL").await;
    }

    #[tokio::test]
    #[ignore = "requires a disposable MySQL database"]
    async fn mysql_wallet() {
        network_wallet("FASTLLM_TEST_MYSQL_URL").await;
    }
}
