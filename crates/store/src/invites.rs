//! Invitations to join a team account: single-use codes that bring a role
//! and a starting quota.

use sqlx::{Connection, FromRow, QueryBuilder};

use crate::error::StoreError;
use crate::members::{MemberRole, add_membership, insert_identity_in, with_personal_account};
use crate::repository::{RepositoryPool, database_seconds, with_db, write_tx};
use fastllm_core::access::AccountKind;
use fastllm_core::quota::Period;

/// An invitation to join a team account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InviteRecord {
    pub id: i64,
    pub account_id: i64,
    pub role: MemberRole,
    /// The membership that sent it; `None` when the platform did.
    pub invited_by: Option<i64>,
    /// The quota the new member starts with.
    pub quota: Option<i64>,
    pub period_quota: Option<(Period, i64)>,
    pub created_at: i64,
    pub expires_at: i64,
    pub used_at: Option<i64>,
    /// The identity that accepted it.
    pub used_by: Option<i64>,
}

/// A fresh invitation and its code, which is shown once.
#[derive(Clone)]
pub struct CreatedInvite {
    pub record: InviteRecord,
    pub code: String,
}

impl std::fmt::Debug for CreatedInvite {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CreatedInvite")
            .field("record", &self.record)
            .finish_non_exhaustive()
    }
}

/// What a new invitation offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NewInvite {
    pub account: i64,
    pub role: MemberRole,
    pub invited_by: Option<i64>,
    pub quota: Option<i64>,
    pub period_quota: Option<(Period, i64)>,
    /// Seconds it stays valid.
    pub ttl_secs: i64,
}

/// Invitation storage shared by all databases.
#[derive(Debug, Clone)]
pub struct Invites {
    pool: RepositoryPool,
}

#[derive(FromRow)]
struct InviteRow {
    id: i64,
    account_id: i64,
    role: String,
    invited_by: Option<i64>,
    quota: Option<i64>,
    period: Option<String>,
    period_quota: Option<i64>,
    created_at: i64,
    expires_at: i64,
    used_at: Option<i64>,
    used_by: Option<i64>,
}

impl From<InviteRow> for InviteRecord {
    fn from(row: InviteRow) -> Self {
        Self {
            id: row.id,
            account_id: row.account_id,
            role: MemberRole::from_name(&row.role).unwrap_or(MemberRole::Member),
            invited_by: row.invited_by,
            quota: row.quota,
            period_quota: row
                .period
                .as_deref()
                .and_then(Period::from_name)
                .zip(row.period_quota),
            created_at: row.created_at,
            expires_at: row.expires_at,
            used_at: row.used_at,
            used_by: row.used_by,
        }
    }
}

#[derive(FromRow)]
struct InvitePreview {
    #[sqlx(flatten)]
    invite: InviteRow,
    account_name: String,
    kind: String,
}

const INVITE_PREFIX: &str = "inv-";

fn missing_invite() -> StoreError {
    StoreError::NotFound("invitation".into())
}

macro_rules! read_by_hash {
    ($db:ty, $tx:ident, $digest:ident) => {{
        let mut query = QueryBuilder::<$db>::new("SELECT * FROM invites WHERE code_hash = ");
        query.push_bind($digest.as_slice());
        let row: InviteRow = query
            .build_query_as()
            .fetch_optional(&mut *$tx)
            .await?
            .ok_or_else(missing_invite)?;
        InviteRecord::from(row)
    }};
}

macro_rules! accept_in {
    ($db:ty, $tx:ident, $dialect:ident, $digest:ident, $identity:ident) => {{
        let mut query =
            QueryBuilder::<$db>::new("SELECT account_id FROM invites WHERE code_hash = ");
        query
            .push_bind($digest.as_slice())
            .push(" AND used_at IS NULL AND expires_at > ")
            .push($dialect.unix_seconds());
        let account: i64 = query
            .build_query_scalar()
            .fetch_optional(&mut *$tx)
            .await?
            .ok_or_else(missing_invite)?;

        // Match membership writes: identity, then account. Take the invite
        // afterwards so this order also works with cascading account deletion.
        let mut identity_lock = QueryBuilder::<$db>::new("SELECT id FROM identities WHERE id = ");
        identity_lock
            .push_bind($identity)
            .push($dialect.for_update());
        identity_lock
            .build_query_scalar::<i64>()
            .fetch_optional(&mut *$tx)
            .await?
            .ok_or_else(|| StoreError::NotFound(format!("identity {}", $identity)))?;
        let mut account_lock = QueryBuilder::<$db>::new("SELECT id FROM users WHERE id = ");
        account_lock.push_bind(account).push($dialect.for_update());
        account_lock
            .build_query_scalar::<i64>()
            .fetch_optional(&mut *$tx)
            .await?
            .ok_or_else(missing_invite)?;

        let mut claim = QueryBuilder::<$db>::new("UPDATE invites SET used_at = ");
        claim
            .push($dialect.unix_seconds())
            .push(", used_by = ")
            .push_bind($identity)
            .push(" WHERE code_hash = ")
            .push_bind($digest.as_slice())
            .push(" AND account_id = ")
            .push_bind(account)
            .push(" AND used_at IS NULL AND expires_at > ")
            .push($dialect.unix_seconds());
        if claim.build().execute(&mut *$tx).await?.rows_affected() == 0 {
            return Err(missing_invite());
        }
        let invite = read_by_hash!($db, $tx, $digest);
        let id = add_membership!($db, $tx, $dialect, $identity, account, invite.role);
        let mut quota = QueryBuilder::<$db>::new("UPDATE members SET quota = ");
        quota
            .push_bind(invite.quota)
            .push(", period = ")
            .push_bind(invite.period_quota.map(|(period, _)| period.as_str()))
            .push(", period_quota = ")
            .push_bind(invite.period_quota.map(|(_, quota)| quota))
            .push(" WHERE id = ")
            .push_bind(id);
        quota.build().execute(&mut *$tx).await?;
        (id, account)
    }};
}

impl Invites {
    pub(crate) fn new(pool: RepositoryPool) -> Self {
        Self { pool }
    }

    /// Creates a single-use invitation for a team account.
    ///
    /// # Errors
    /// Fails if the account is missing or is personal, the role is invalid,
    /// or a quota is negative.
    pub async fn create(&self, n: &NewInvite) -> Result<CreatedInvite, StoreError> {
        if !n.role.fits(false) {
            return Err(StoreError::Invalid(format!(
                "role `{}` is not available on customer accounts",
                n.role.as_str()
            )));
        }
        if n.quota.is_some_and(|q| q < 0) || n.period_quota.is_some_and(|(_, q)| q < 0) {
            return Err(StoreError::Invalid("a quota cannot be negative".into()));
        }
        let code = crate::secret::generate_with(INVITE_PREFIX)?;
        let digest = crate::secret::hash(&code);
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            let mut query =
                QueryBuilder::<Db>::new("SELECT kind FROM users WHERE NOT platform AND id = ");
            query.push_bind(n.account).push(dialect.for_update());
            let kind: Option<String> = query.build_query_scalar().fetch_optional(&mut *tx).await?;
            match kind.as_deref().and_then(AccountKind::from_name) {
                None => return Err(StoreError::NotFound(format!("account {}", n.account))),
                Some(AccountKind::Personal) => {
                    return Err(StoreError::Invalid(
                        "a personal account has no other members; make it a team first".into(),
                    ));
                }
                Some(AccountKind::Team) => {}
            }
            let expires = database_seconds!(Db, &mut *tx, dialect)
                .checked_add(n.ttl_secs)
                .ok_or_else(|| StoreError::Invalid("invitation expiry is out of range".into()))?;
            let mut insert = QueryBuilder::<Db>::new(
                "INSERT INTO invites (account_id, code_hash, role, invited_by, quota, period, period_quota, expires_at) ",
            );
            insert.push_values(std::iter::once(n), |mut row, invite| {
                row.push_bind(invite.account)
                    .push_bind(digest.as_slice())
                    .push_bind(invite.role.as_str())
                    .push_bind(invite.invited_by)
                    .push_bind(invite.quota)
                    .push_bind(invite.period_quota.map(|(period, _)| period.as_str()))
                    .push_bind(invite.period_quota.map(|(_, quota)| quota))
                    .push_bind(expires);
            });
            insert.build().execute(&mut *tx).await?;
            let record = read_by_hash!(Db, tx, digest);
            tx.commit().await?;
            Ok(CreatedInvite { record, code })
        })
    }

    /// Returns the account's invitations, newest first.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn list(&self, account: i64) -> Result<Vec<InviteRecord>, StoreError> {
        with_db!(&self.pool, |Db, conn, _dialect| {
            let mut query = QueryBuilder::<Db>::new("SELECT * FROM invites WHERE account_id = ");
            query.push_bind(account).push(" ORDER BY id DESC");
            let rows: Vec<InviteRow> = query.build_query_as().fetch_all(&mut *conn).await?;
            Ok(rows.into_iter().map(InviteRecord::from).collect())
        })
    }

    /// Withdraws an unused invitation.
    ///
    /// # Errors
    /// Fails if there is no matching unused invitation.
    pub async fn revoke(&self, account: i64, id: i64) -> Result<(), StoreError> {
        with_db!(&self.pool, |Db, conn, _dialect| {
            let mut query = QueryBuilder::<Db>::new("DELETE FROM invites WHERE id = ");
            query
                .push_bind(id)
                .push(" AND account_id = ")
                .push_bind(account)
                .push(" AND used_at IS NULL");
            if query.build().execute(&mut *conn).await?.rows_affected() == 0 {
                return Err(StoreError::NotFound(format!("invite {id}")));
            }
            Ok(())
        })
    }

    /// Reads a live invitation and the account it is for.
    ///
    /// # Errors
    /// Fails if the code is unknown, used or expired.
    pub async fn peek(
        &self,
        code: &str,
    ) -> Result<(InviteRecord, String, AccountKind), StoreError> {
        let digest = crate::secret::hash(code);
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut query = QueryBuilder::<Db>::new(
                "SELECT i.*, u.name AS account_name, u.kind FROM invites i
                 JOIN users u ON u.id = i.account_id WHERE i.code_hash = ",
            );
            query
                .push_bind(digest.as_slice())
                .push(" AND i.used_at IS NULL AND i.expires_at > ")
                .push(dialect.unix_seconds());
            let preview: InvitePreview = query
                .build_query_as()
                .fetch_optional(&mut *conn)
                .await?
                .ok_or_else(missing_invite)?;
            Ok((
                preview.invite.into(),
                preview.account_name,
                AccountKind::from_name(&preview.kind).unwrap_or_default(),
            ))
        })
    }

    /// Uses an invitation and adds the identity with its offered role and quota.
    ///
    /// # Errors
    /// Fails when the code is invalid or the identity cannot join the team.
    pub async fn accept(&self, code: &str, identity: i64) -> Result<i64, StoreError> {
        let digest = crate::secret::hash(code);
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            let (member, _) = accept_in!(Db, tx, dialect, digest, identity);
            tx.commit().await?;
            Ok(member)
        })
    }

    /// Creates a login, its team membership and personal account in the
    /// transaction that consumes the invitation.
    ///
    /// # Errors
    /// Fails when the code is invalid, the login is unavailable, or an account cannot be created.
    pub async fn accept_new(
        &self,
        code: &str,
        username: &str,
        display_name: Option<&str>,
        password_hash: &str,
    ) -> Result<(i64, i64), StoreError> {
        let digest = crate::secret::hash(code);
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            let identity = insert_identity_in!(Db, tx, username, display_name, password_hash);
            let (member, account) = accept_in!(Db, tx, dialect, digest, identity);
            with_personal_account!(Db, tx, identity, account, username);
            tx.commit().await?;
            Ok((identity, member))
        })
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::{SecretKey, Store};

    async fn store() -> Store {
        Store::in_memory(SecretKey::generate().unwrap().0)
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn invites_are_single_use_and_bring_their_role_and_quota() {
        let s = store().await;
        let (m, inv) = (s.members(), s.invites());
        let owner = m.create_identity("owner", None, "h").await.unwrap();
        let team = m
            .create_owned_account(owner, "lab", AccountKind::Team)
            .await
            .unwrap();
        let new = |role| NewInvite {
            account: team.account_id,
            role,
            invited_by: Some(team.id),
            quota: Some(5_000_000),
            period_quota: Some((Period::Month, 1_000_000)),
            ttl_secs: 3600,
        };
        let made = inv.create(&new(MemberRole::Member)).await.unwrap();
        assert!(made.code.starts_with("inv-"));
        let (peeked, name, _) = inv.peek(&made.code).await.unwrap();
        assert_eq!((peeked.id, name.as_str()), (made.record.id, "lab"));

        let dan = m.create_identity("dan", None, "h").await.unwrap();
        let joined = inv.accept(&made.code, dan).await.unwrap();
        let rec = m.get(joined).await.unwrap();
        assert_eq!(rec.role, MemberRole::Member);
        assert_eq!(
            (rec.quota.total, rec.quota.period),
            (Some(5_000_000), Some((Period::Month, 1_000_000)))
        );
        // Used up.
        let eve = m.create_identity("eve", None, "h").await.unwrap();
        assert!(matches!(
            inv.accept(&made.code, eve).await,
            Err(StoreError::NotFound(_))
        ));
        // A new login through an invite that fails leaves no login.
        let other = inv.create(&new(MemberRole::Viewer)).await.unwrap();
        inv.revoke(team.account_id, other.record.id).await.unwrap();
        assert!(
            inv.accept_new(&other.code, "frank", None, "h")
                .await
                .is_err()
        );
        assert!(m.identity_by_name("frank").await.unwrap().is_none());
        // Expired.
        let stale = inv
            .create(&NewInvite {
                ttl_secs: -1,
                ..new(MemberRole::Member)
            })
            .await
            .unwrap();
        assert!(inv.peek(&stale.code).await.is_err());
        // A personal account cannot invite.
        let solo = m.sign_up("solo", None, "h").await.unwrap();
        assert!(
            inv.create(&NewInvite {
                account: solo.account_id,
                ..new(MemberRole::Member)
            })
            .await
            .is_err()
        );
    }
}
