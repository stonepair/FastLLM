//! Refresh tokens for admin UI logins, with rotation and reuse detection.
//!
//! See SQLite migration 0003 for the model: one row per
//! login, holding the current token and the one it replaced. Tokens are 32
//! random bytes, base64url-encoded; only their SHA-256 is stored.

use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use sqlx::{Connection, Database, Encode, FromRow, QueryBuilder, Type};

use crate::error::StoreError;
use crate::repository::{RepositoryPool, database_seconds, with_db, write_tx};
use crate::secret::hash;

/// Outcome of [`RefreshTokens::rotate`].
#[derive(Debug, PartialEq, Eq)]
pub enum Rotation {
    /// The token was current; `token` now replaces it. `subject` is whose
    /// login it is.
    Rotated {
        token: String,
        family: String,
        subject: Vec<u8>,
    },
    /// Unknown, expired, revoked, or issued for another subject.
    Invalid,
    /// The token was replaced a moment ago, most likely by a concurrent
    /// request from the same browser. Rejected, but the login stays valid.
    Stale,
    /// The token was replaced earlier: it leaked. The login has been
    /// revoked.
    Reused { family: String },
}

/// Where a login was last used from, as the console shows it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Device {
    pub ip: Option<String>,
    pub user_agent: Option<String>,
}

/// A live login of one subject, for "where am I signed in".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoginRecord {
    /// The row id: names the login to end it, without being its secret.
    pub id: i64,
    pub family: String,
    pub device: Device,
    /// Unix seconds.
    pub created_at: i64,
    /// Unix seconds: the last refresh, or the sign-in when never refreshed.
    pub last_used_at: i64,
    /// Unix seconds: when the login ends however often it is refreshed.
    pub expires_at: i64,
}

/// Refresh token storage, on the [`Store`](crate::Store) database.
#[derive(Debug, Clone)]
pub struct RefreshTokens {
    pool: RepositoryPool,
}

// Shared with identity updates so a password or enabled-state change and
// its session revocations commit together.
macro_rules! revoke_subject_in {
    ($db:ty, $tx:ident, $dialect:ident, $subject:expr, $keep:expr) => {{
        let subject: &[u8] = $subject;
        let keep: Option<&str> = $keep;
        let clock = $dialect.unix_seconds();
        if matches!($dialect, $crate::query::Dialect::Mysql) {
            let mut query = sqlx::QueryBuilder::<$db>::new(
                "SELECT id, family, family_expires_at FROM admin_logins WHERE subject = ",
            );
            query.push_bind(subject).push(" AND revoked_at IS NULL");
            if let Some(keep) = keep {
                query.push(" AND family <> ").push_bind(keep);
            }
            query
                .push(" AND family_expires_at > ")
                .push(clock)
                .push(" ORDER BY id")
                .push($dialect.for_update());
            let rows = query
                .build_query_as::<(i64, String, i64)>()
                .fetch_all(&mut *$tx)
                .await?;
            let now = $crate::repository::database_seconds!($db, &mut *$tx, $dialect);
            let live: Vec<_> = rows
                .into_iter()
                .filter(|(_, _, expiry)| *expiry > now)
                .collect();
            if !live.is_empty() {
                let ids: Vec<_> = live.iter().map(|(id, _, _)| *id).collect();
                let mut update =
                    sqlx::QueryBuilder::<$db>::new("UPDATE admin_logins SET revoked_at = ");
                update.push_bind(now).push(" WHERE id IN (");
                $dialect.push_json_list(&mut update, serde_json::json!(ids).to_string(), true);
                update.push(")");
                update.build().execute(&mut *$tx).await?;
            }
            live.into_iter().map(|(_, family, _)| family).collect()
        } else {
            let mut query = sqlx::QueryBuilder::<$db>::new("UPDATE admin_logins SET revoked_at = ");
            query
                .push(clock)
                .push(" WHERE subject = ")
                .push_bind(subject)
                .push(" AND revoked_at IS NULL AND family_expires_at > ")
                .push(clock);
            if let Some(keep) = keep {
                query.push(" AND family <> ").push_bind(keep);
            }
            query.push(" RETURNING family");
            query
                .build_query_scalar::<String>()
                .fetch_all(&mut *$tx)
                .await?
        }
    }};
}
pub(crate) use revoke_subject_in;

impl RefreshTokens {
    pub(crate) fn new(pool: RepositoryPool) -> Self {
        Self { pool }
    }

    /// Starts a login for `subject` and returns `(token, family)`.
    ///
    /// `subject` identifies whose login this is; [`rotate`](Self::rotate)
    /// rejects a token presented for a different subject. Each token
    /// expires after `idle` unless rotated; the login ends after `max`
    /// however often it is refreshed.
    ///
    /// # Errors
    /// Fails on a database error or when the RNG is unavailable.
    pub async fn issue(
        &self,
        subject: &[u8],
        device: &Device,
        idle: Duration,
        max: Duration,
    ) -> Result<(String, String), StoreError> {
        let family = random_token()?;
        let token = random_token()?;
        let digest = hash(&token);
        with_db!(&self.pool, |Db, conn, dialect| {
            let now = database_seconds!(Db, &mut *conn, dialect);
            let end = now.saturating_add(secs(max));
            let mut query = QueryBuilder::<Db>::new(
                "INSERT INTO admin_logins (family, subject, current_hash, created_at,
                  expires_at, family_expires_at, ip, user_agent) ",
            );
            query.push_values(std::iter::once(subject), |mut values, subject| {
                values
                    .push_bind(&family)
                    .push_bind(subject)
                    .push_bind(digest.as_slice())
                    .push_bind(now)
                    .push_bind(now.saturating_add(secs(idle)).min(end))
                    .push_bind(end)
                    .push_bind(device.ip.as_deref())
                    .push_bind(device.user_agent.as_deref().map(clip));
            });
            query.build().execute(&mut *conn).await?;
        });
        Ok((token, family))
    }

    /// Exchanges `presented` for a new token in the same login, valid for
    /// `idle` from now but never past the login's end, and records
    /// `device` as where it was last used. The previous token
    /// presented again less than `grace` after it was replaced is
    /// [`Rotation::Stale`]; later reuse revokes the login. Times are whole
    /// seconds, so a zero `grace` treats every reuse as theft.
    ///
    /// # Errors
    /// Fails on a database error or when the RNG is unavailable.
    pub async fn rotate(
        &self,
        presented: &str,
        subject: Option<&[u8]>,
        device: &Device,
        idle: Duration,
        grace: Duration,
    ) -> Result<Rotation, StoreError> {
        let digest = hash(presented);
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            let mut query = find_token::<Db>("SELECT * FROM admin_logins WHERE ", &digest);
            query.push(dialect.for_update());
            let Some(row) = query
                .build_query_as::<RefreshRow>()
                .fetch_optional(&mut *tx)
                .await?
            else {
                return Ok(Rotation::Invalid);
            };
            let now = database_seconds!(Db, &mut *tx, dialect);
            if row.revoked_at.is_some()
                || row.family_expires_at <= now
                || subject.is_some_and(|subject| row.subject != subject)
            {
                return Ok(Rotation::Invalid);
            }
            if row.current_hash != digest {
                let ago = row
                    .rotated_at
                    .map_or(i64::MAX, |then| now.saturating_sub(then));
                if ago < secs(grace) {
                    return Ok(Rotation::Stale);
                }
                revoke_id::<Db>(&mut *tx, row.id, now).await?;
                tx.commit().await?;
                return Ok(Rotation::Reused { family: row.family });
            }
            if row.expires_at <= now {
                return Ok(Rotation::Invalid);
            }
            let token = random_token()?;
            let replacement = hash(&token);
            let mut update = QueryBuilder::<Db>::new(
                "UPDATE admin_logins SET previous_hash = current_hash, current_hash = ",
            );
            update
                .push_bind(replacement.as_slice())
                .push(", rotated_at = ")
                .push_bind(now)
                .push(", expires_at = ")
                .push_bind(now.saturating_add(secs(idle)).min(row.family_expires_at));
            if let Some(ip) = device.ip.as_deref() {
                update.push(", ip = ").push_bind(ip);
            }
            if let Some(agent) = device.user_agent.as_deref() {
                update.push(", user_agent = ").push_bind(clip(agent));
            }
            update.push(" WHERE id = ").push_bind(row.id);
            update.build().execute(&mut *tx).await?;
            tx.commit().await?;
            Ok(Rotation::Rotated {
                token,
                family: row.family,
                subject: row.subject,
            })
        })
    }

    /// Revokes the login `presented` belongs to (logout) and returns its
    /// family. Unknown tokens are ignored.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn revoke(&self, presented: &str) -> Result<Option<String>, StoreError> {
        let digest = hash(presented);
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            let mut query = find_token::<Db>(
                "SELECT id, family, revoked_at FROM admin_logins WHERE ",
                &digest,
            );
            query.push(dialect.for_update());
            let row: Option<(i64, String, Option<i64>)> =
                query.build_query_as().fetch_optional(&mut *tx).await?;
            let Some((id, family, revoked)) = row else {
                return Ok(None);
            };
            if revoked.is_none() {
                let now = database_seconds!(Db, &mut *tx, dialect);
                revoke_id::<Db>(&mut *tx, id, now).await?;
            }
            tx.commit().await?;
            Ok(Some(family))
        })
    }

    /// The live logins of `subject`, most recently used first.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn list(&self, subject: &[u8]) -> Result<Vec<LoginRecord>, StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut query = QueryBuilder::<Db>::new(
                "SELECT id, family, ip, user_agent, created_at,
                        coalesce(rotated_at, created_at) AS last_used_at,
                        family_expires_at AS expires_at
                 FROM admin_logins WHERE subject = ",
            );
            let now = dialect.unix_seconds();
            query
                .push_bind(subject)
                .push(" AND revoked_at IS NULL AND expires_at > ")
                .push(now)
                .push(" AND family_expires_at > ")
                .push(now)
                .push(" ORDER BY last_used_at DESC, id DESC");
            let rows = query
                .build_query_as::<LoginRow>()
                .fetch_all(&mut *conn)
                .await?;
            Ok(rows.into_iter().map(LoginRecord::from).collect())
        })
    }

    /// Ends the login `id` of `subject`, if it is theirs and live, and
    /// returns its family.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn revoke_login(
        &self,
        subject: &[u8],
        id: i64,
    ) -> Result<Option<String>, StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            let mut query = QueryBuilder::<Db>::new(
                "SELECT family, family_expires_at FROM admin_logins WHERE id = ",
            );
            query
                .push_bind(id)
                .push(" AND subject = ")
                .push_bind(subject)
                .push(" AND revoked_at IS NULL")
                .push(dialect.for_update());
            let Some((family, expiry)) = query
                .build_query_as::<(String, i64)>()
                .fetch_optional(&mut *tx)
                .await?
            else {
                return Ok(None);
            };
            let now = database_seconds!(Db, &mut *tx, dialect);
            if expiry <= now {
                return Ok(None);
            }
            revoke_id::<Db>(&mut *tx, id, now).await?;
            tx.commit().await?;
            Ok(Some(family))
        })
    }

    /// Ends every live login of `subject` except `keep`, e.g. after a
    /// password change. Returns the families ended, so their access
    /// tokens can be stopped too.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn revoke_subject(
        &self,
        subject: &[u8],
        keep: Option<&str>,
    ) -> Result<Vec<String>, StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            let ended = revoke_subject_in!(Db, tx, dialect, subject, keep);
            tx.commit().await?;
            Ok(ended)
        })
    }

    /// Whether the login `family` may still be used: not revoked and not
    /// past its end. Checked on every console request, so a login ended
    /// anywhere (the command line, another instance) stops at once.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn is_live(&self, family: &str) -> Result<bool, StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut query =
                QueryBuilder::<Db>::new("SELECT revoked_at IS NULL AND family_expires_at > ");
            query
                .push(dialect.unix_seconds())
                .push(" FROM admin_logins WHERE family = ")
                .push_bind(family);
            let live = query
                .build_query_scalar::<bool>()
                .fetch_optional(&mut *conn)
                .await?;
            Ok(live == Some(true))
        })
    }

    /// Revokes every live login. Returns how many were affected.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn revoke_all(&self) -> Result<u64, StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let now = dialect.unix_seconds();
            let mut query = QueryBuilder::<Db>::new("UPDATE admin_logins SET revoked_at = ");
            query
                .push(now)
                .push(" WHERE revoked_at IS NULL AND family_expires_at > ")
                .push(now);
            Ok(query.build().execute(&mut *conn).await?.rows_affected())
        })
    }

    /// Deletes logins that can no longer be used: past their absolute
    /// lifetime, or idle past their current token's expiry. Run it
    /// periodically. Returns how many rows went.
    ///
    /// Revoked logins stay until they would have expired, so a replayed
    /// token still gets a definite "revoked" rather than "unknown".
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn prune(&self) -> Result<u64, StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let now = dialect.unix_seconds();
            let mut query =
                QueryBuilder::<Db>::new("DELETE FROM admin_logins WHERE family_expires_at <= ");
            query
                .push(now)
                .push(" OR (revoked_at IS NULL AND expires_at <= ")
                .push(now)
                .push(")");
            Ok(query.build().execute(&mut *conn).await?.rows_affected())
        })
    }
}

#[derive(FromRow)]
struct RefreshRow {
    id: i64,
    family: String,
    subject: Vec<u8>,
    current_hash: Vec<u8>,
    revoked_at: Option<i64>,
    rotated_at: Option<i64>,
    expires_at: i64,
    family_expires_at: i64,
}

#[derive(FromRow)]
struct LoginRow {
    id: i64,
    family: String,
    ip: Option<String>,
    user_agent: Option<String>,
    created_at: i64,
    last_used_at: i64,
    expires_at: i64,
}

impl From<LoginRow> for LoginRecord {
    fn from(row: LoginRow) -> Self {
        Self {
            id: row.id,
            family: row.family,
            device: Device {
                ip: row.ip,
                user_agent: row.user_agent,
            },
            created_at: row.created_at,
            last_used_at: row.last_used_at,
            expires_at: row.expires_at,
        }
    }
}

fn find_token<Db: Database>(select: &'static str, digest: &[u8]) -> QueryBuilder<Db>
where
    for<'a> &'a [u8]: Encode<'a, Db> + Type<Db>,
{
    let mut query = QueryBuilder::new(select);
    query
        .push("current_hash = ")
        .push_bind(digest)
        .push(" OR previous_hash = ")
        .push_bind(digest);
    query
}

async fn revoke_id<Db: Database>(
    conn: &mut Db::Connection,
    id: i64,
    now: i64,
) -> Result<(), StoreError>
where
    Db::Arguments: sqlx::IntoArguments<Db>,
    for<'a> i64: Encode<'a, Db> + Type<Db>,
    for<'a> &'a mut Db::Connection: sqlx::Executor<'a, Database = Db>,
{
    let mut query = QueryBuilder::<Db>::new("UPDATE admin_logins SET revoked_at = ");
    query.push_bind(now).push(" WHERE id = ").push_bind(id);
    query.build().execute(conn).await?;
    Ok(())
}

/// The refresh token subject of identity `id`'s logins, so a token
/// issued to one person cannot be refreshed as another.
#[must_use]
pub fn identity_subject(id: i64) -> Vec<u8> {
    format!("identity:{id}").into_bytes()
}

/// The identity a subject names, if it names one.
#[must_use]
pub fn subject_identity(subject: &[u8]) -> Option<i64> {
    std::str::from_utf8(subject)
        .ok()?
        .strip_prefix("identity:")?
        .parse()
        .ok()
}

fn random_token() -> Result<String, StoreError> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|_| StoreError::Rng)?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

/// A user agent as stored: enough to tell browsers apart.
fn clip(ua: &str) -> &str {
    match ua.char_indices().nth(256) {
        Some((i, _)) => &ua[..i],
        None => ua,
    }
}

fn secs(d: Duration) -> i64 {
    i64::try_from(d.as_secs()).unwrap_or(i64::MAX)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::{SecretKey, Store};

    const TTL: Duration = Duration::from_secs(3600);
    const NO_GRACE: Duration = Duration::ZERO;

    async fn tokens() -> RefreshTokens {
        Store::in_memory(SecretKey::generate().unwrap().0)
            .await
            .unwrap()
            .refresh_tokens()
    }

    fn rotated(r: Rotation) -> (String, String) {
        match r {
            Rotation::Rotated { token, family, .. } => (token, family),
            other => panic!("expected Rotated, got {other:?}"),
        }
    }

    fn sqlite_pool(tokens: &RefreshTokens) -> &sqlx::SqlitePool {
        let RepositoryPool::Sqlite(pool, _) = &tokens.pool else {
            panic!("expected a SQLite test pool");
        };
        pool
    }

    async fn rows(t: &RefreshTokens) -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM admin_logins")
            .fetch_one(sqlite_pool(t))
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn rotation_replaces_the_token_in_place() {
        let t = tokens().await;
        let (mut tok, family) = t
            .issue(b"admin", &Device::default(), TTL, TTL)
            .await
            .unwrap();
        for _ in 0..50 {
            let (next, fam) = rotated(
                t.rotate(&tok, Some(b"admin"), &Device::default(), TTL, NO_GRACE)
                    .await
                    .unwrap(),
            );
            assert_eq!(fam, family);
            assert_ne!(next, tok);
            tok = next;
        }
        assert_eq!(
            rows(&t).await,
            1,
            "one row per login, however often refreshed"
        );
    }

    #[tokio::test]
    async fn reuse_revokes_the_login() {
        let t = tokens().await;
        let (first, family) = t
            .issue(b"admin", &Device::default(), TTL, TTL)
            .await
            .unwrap();
        let (second, _) = rotated(
            t.rotate(&first, Some(b"admin"), &Device::default(), TTL, NO_GRACE)
                .await
                .unwrap(),
        );
        // An attacker replays the old token after the owner rotated.
        assert_eq!(
            t.rotate(&first, Some(b"admin"), &Device::default(), TTL, NO_GRACE)
                .await
                .unwrap(),
            Rotation::Reused { family }
        );
        // The owner's current token is now dead too.
        assert_eq!(
            t.rotate(&second, Some(b"admin"), &Device::default(), TTL, NO_GRACE)
                .await
                .unwrap(),
            Rotation::Invalid
        );
    }

    #[tokio::test]
    async fn reuse_within_grace_is_stale_not_theft() {
        let t = tokens().await;
        let (first, _) = t
            .issue(b"admin", &Device::default(), TTL, TTL)
            .await
            .unwrap();
        let (second, _) = rotated(
            t.rotate(&first, Some(b"admin"), &Device::default(), TTL, TTL)
                .await
                .unwrap(),
        );
        assert_eq!(
            t.rotate(&first, Some(b"admin"), &Device::default(), TTL, TTL)
                .await
                .unwrap(),
            Rotation::Stale
        );
        rotated(
            t.rotate(&second, Some(b"admin"), &Device::default(), TTL, TTL)
                .await
                .unwrap(),
        );
    }

    #[tokio::test]
    async fn tokens_older_than_the_previous_one_are_unknown() {
        let t = tokens().await;
        let (first, _) = t
            .issue(b"admin", &Device::default(), TTL, TTL)
            .await
            .unwrap();
        let (second, _) = rotated(
            t.rotate(&first, Some(b"admin"), &Device::default(), TTL, NO_GRACE)
                .await
                .unwrap(),
        );
        let (third, _) = rotated(
            t.rotate(&second, Some(b"admin"), &Device::default(), TTL, NO_GRACE)
                .await
                .unwrap(),
        );
        // Only one generation back is remembered.
        assert_eq!(
            t.rotate(&first, Some(b"admin"), &Device::default(), TTL, NO_GRACE)
                .await
                .unwrap(),
            Rotation::Invalid
        );
        rotated(
            t.rotate(&third, Some(b"admin"), &Device::default(), TTL, NO_GRACE)
                .await
                .unwrap(),
        );
    }

    #[tokio::test]
    async fn wrong_subject_expired_and_unknown_are_invalid() {
        let t = tokens().await;
        let (tok, _) = t
            .issue(b"admin", &Device::default(), TTL, TTL)
            .await
            .unwrap();
        assert_eq!(
            t.rotate(&tok, Some(b"other"), &Device::default(), TTL, NO_GRACE)
                .await
                .unwrap(),
            Rotation::Invalid
        );
        assert_eq!(
            t.rotate("nope", Some(b"admin"), &Device::default(), TTL, NO_GRACE)
                .await
                .unwrap(),
            Rotation::Invalid
        );
        let (expired, _) = t
            .issue(b"admin", &Device::default(), Duration::ZERO, TTL)
            .await
            .unwrap();
        assert_eq!(
            t.rotate(&expired, Some(b"admin"), &Device::default(), TTL, NO_GRACE)
                .await
                .unwrap(),
            Rotation::Invalid
        );
    }

    #[tokio::test]
    async fn refreshing_never_outlives_the_login() {
        let t = tokens().await;
        let (tok, family) = t
            .issue(b"admin", &Device::default(), TTL, TTL)
            .await
            .unwrap();
        // Pretend the login started long ago and its lifetime is nearly up.
        sqlx::query("UPDATE admin_logins SET family_expires_at = unixepoch() + 1 WHERE family = ?")
            .bind(&family)
            .execute(sqlite_pool(&t))
            .await
            .unwrap();
        rotated(
            t.rotate(&tok, Some(b"admin"), &Device::default(), TTL, NO_GRACE)
                .await
                .unwrap(),
        );
        let exp: i64 = sqlx::query_scalar(
            "SELECT expires_at - unixepoch() FROM admin_logins WHERE family = ?",
        )
        .bind(&family)
        .fetch_one(sqlite_pool(&t))
        .await
        .unwrap();
        assert!(exp <= 1, "capped at the login's end, got {exp}s");
    }

    #[tokio::test]
    async fn logout_and_revoke_all() {
        let t = tokens().await;
        let (a, fam_a) = t
            .issue(b"admin", &Device::default(), TTL, TTL)
            .await
            .unwrap();
        let (b, _) = t
            .issue(b"admin", &Device::default(), TTL, TTL)
            .await
            .unwrap();
        assert_eq!(t.revoke(&a).await.unwrap(), Some(fam_a));
        assert_eq!(t.revoke("nope").await.unwrap(), None);
        assert_eq!(
            t.rotate(&a, Some(b"admin"), &Device::default(), TTL, NO_GRACE)
                .await
                .unwrap(),
            Rotation::Invalid
        );
        assert_eq!(t.revoke_all().await.unwrap(), 1);
        assert_eq!(
            t.rotate(&b, Some(b"admin"), &Device::default(), TTL, NO_GRACE)
                .await
                .unwrap(),
            Rotation::Invalid
        );
    }

    #[tokio::test]
    async fn a_subject_lists_and_ends_its_own_logins() {
        let t = tokens().await;
        let phone = Device {
            ip: Some("203.0.113.5".into()),
            user_agent: Some("Phone".into()),
        };
        let (a, fam_a) = t.issue(b"ann", &phone, TTL, TTL).await.unwrap();
        t.issue(b"ann", &Device::default(), TTL, TTL).await.unwrap();
        let (bob, fam_bob) = t.issue(b"bob", &Device::default(), TTL, TTL).await.unwrap();

        let laptop = Device {
            ip: Some("198.51.100.7".into()),
            user_agent: None,
        };
        rotated(
            t.rotate(&a, Some(b"ann"), &laptop, TTL, NO_GRACE)
                .await
                .unwrap(),
        );
        let list = t.list(b"ann").await.unwrap();
        assert_eq!(list.len(), 2);
        let mine = list.iter().find(|l| l.family == fam_a).unwrap();
        // The new address, the user agent kept.
        assert_eq!(mine.device.ip.as_deref(), Some("198.51.100.7"));
        assert_eq!(mine.device.user_agent.as_deref(), Some("Phone"));

        let b = list.iter().find(|l| l.family != fam_a).unwrap();
        let bobs = t.list(b"bob").await.unwrap()[0].clone();
        assert_eq!(bobs.family, fam_bob);
        // Someone else's login is not theirs to end.
        assert_eq!(t.revoke_login(b"ann", bobs.id).await.unwrap(), None);
        assert_eq!(
            t.revoke_login(b"ann", b.id).await.unwrap().as_ref(),
            Some(&b.family)
        );
        assert_eq!(
            t.revoke_login(b"ann", b.id).await.unwrap(),
            None,
            "already ended"
        );
        assert_eq!(t.list(b"ann").await.unwrap().len(), 1);

        t.issue(b"ann", &Device::default(), TTL, TTL).await.unwrap();
        let ended = t.revoke_subject(b"ann", Some(&fam_a)).await.unwrap();
        assert_eq!(ended.len(), 1, "all but the kept one");
        assert_eq!(t.list(b"ann").await.unwrap()[0].family, fam_a);
        assert_eq!(t.revoke_subject(b"ann", None).await.unwrap(), vec![fam_a]);
        assert!(t.list(b"ann").await.unwrap().is_empty());
        rotated(
            t.rotate(&bob, Some(b"bob"), &Device::default(), TTL, NO_GRACE)
                .await
                .unwrap(),
        );
    }

    #[tokio::test]
    async fn prune_drops_only_unusable_logins() {
        let t = tokens().await;
        let (live, _) = t
            .issue(b"admin", &Device::default(), TTL, TTL)
            .await
            .unwrap();
        t.issue(b"admin", &Device::default(), Duration::ZERO, TTL)
            .await
            .unwrap(); // idle-expired
        t.issue(b"admin", &Device::default(), Duration::ZERO, Duration::ZERO)
            .await
            .unwrap(); // ended
        let (revoked, _) = t
            .issue(b"admin", &Device::default(), TTL, TTL)
            .await
            .unwrap();
        t.revoke(&revoked).await.unwrap();

        assert_eq!(t.prune().await.unwrap(), 2);
        assert_eq!(rows(&t).await, 2, "live and revoked-but-unexpired remain");
        rotated(
            t.rotate(&live, Some(b"admin"), &Device::default(), TTL, NO_GRACE)
                .await
                .unwrap(),
        );
        assert_eq!(
            t.rotate(&revoked, Some(b"admin"), &Device::default(), TTL, NO_GRACE)
                .await
                .unwrap(),
            Rotation::Invalid
        );
    }
}
