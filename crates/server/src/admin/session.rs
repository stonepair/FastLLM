//! Admin UI login: a short-lived access token plus a rotating refresh token.
//!
//! - The access token is a JWT (HS256) in the `fastllm_access` cookie, sent
//!   with every admin request and checked without touching the database.
//!   It lasts [`ACCESS_TTL`]. Its signing key is derived from
//!   `FASTLLM_SECRET_KEY`, so access tokens survive restarts and every
//!   instance sharing that key accepts them.
//! - The refresh token is random, stored only as a hash
//!   ([`fastllm_store::RefreshTokens`]), and lives in the `fastllm_refresh`
//!   cookie, scoped to `/api/admin/session` so ordinary requests never
//!   carry it. Each use replaces it; reusing a replaced one revokes the
//!   whole login. It expires after [`REFRESH_IDLE`] without use, and
//!   [`REFRESH_MAX`] after login regardless.
//!
//! Both cookies are `HttpOnly` (page scripts cannot read them) and
//! `SameSite=Strict`. Every console request also checks that its login
//! has not ended (one indexed lookup, beside the identity and membership
//! it reads anyway), so a login ended anywhere stops at once: logging
//! out, a detected reuse, ending it from the devices list, a new
//! password, disabling the person, on any instance or from the command
//! line. Logins this process ended also go on an in-memory denylist,
//! which answers before the database is asked.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use jsonwebtoken::{Algorithm, DecodingKey, EncodingKey, Header, Validation};
use serde::{Deserialize, Serialize};

pub(crate) const ACCESS_COOKIE: &str = "fastllm_access";
pub(crate) const REFRESH_COOKIE: &str = "fastllm_refresh";
pub(crate) const ACCESS_PATH: &str = "/api/admin";
pub(crate) const REFRESH_PATH: &str = "/api/admin/session";

pub(crate) const ACCESS_TTL: Duration = Duration::from_secs(15 * 60);
pub(crate) const REFRESH_IDLE: Duration = Duration::from_secs(7 * 24 * 60 * 60);
pub(crate) const REFRESH_MAX: Duration = Duration::from_secs(30 * 24 * 60 * 60);
/// Reuse of a just-rotated refresh token within this window is taken as a
/// race between two tabs of the same browser, not theft.
pub(crate) const REFRESH_GRACE: Duration = Duration::from_secs(10);

const SUBJECT: &str = "admin";

#[derive(Debug, Serialize, Deserialize)]
struct Claims {
    sub: String,
    /// Login (refresh token family) this access token belongs to.
    fam: String,
    /// The identity signed in. Absent only in tokens from before the
    /// console stopped signing in with the admin token; those are refused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mid: Option<i64>,
    iat: u64,
    exp: u64,
}

/// A valid access token's login and identity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Login {
    pub(crate) family: String,
    /// `None` only in old admin token logins, which are refused.
    pub(crate) identity: Option<i64>,
}

/// Signs and checks access tokens.
pub(crate) struct AccessTokens {
    encoding: EncodingKey,
    decoding: DecodingKey,
    validation: Validation,
    /// Logins ended before their access tokens expire: family -> when the
    /// entry can be dropped (no access token outlives it).
    revoked: Mutex<HashMap<String, Instant>>,
}

impl std::fmt::Debug for AccessTokens {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AccessTokens").finish_non_exhaustive()
    }
}

impl AccessTokens {
    /// Label for [`fastllm_store::Store::derive_key`]. Changing it
    /// invalidates every access token, like rotating the master key.
    pub(crate) const KEY_PURPOSE: &[u8] = b"admin-access-token/v1";

    /// Creates a signer using `key` (32 bytes of secret material).
    ///
    /// # Errors
    /// Fails when the key cannot be loaded into the JWT library.
    pub(crate) fn new(key: &[u8; 32]) -> anyhow::Result<Self> {
        let mut validation = Validation::new(Algorithm::HS256);
        validation.leeway = 5;
        validation.set_required_spec_claims(&["exp", "sub"]);
        validation.sub = Some(SUBJECT.to_owned());
        Ok(Self {
            encoding: EncodingKey::from_secret(key)?,
            decoding: DecodingKey::from_secret(key)?,
            validation,
            revoked: Mutex::new(HashMap::new()),
        })
    }

    /// Issues an access token for the login `family` of `identity`.
    pub(crate) fn issue(
        &self,
        family: &str,
        identity: Option<i64>,
    ) -> Result<String, jsonwebtoken::errors::Error> {
        let now = unix_now();
        let claims = Claims {
            sub: SUBJECT.to_owned(),
            fam: family.to_owned(),
            mid: identity,
            iat: now,
            exp: now + ACCESS_TTL.as_secs(),
        };
        jsonwebtoken::encode(&Header::new(Algorithm::HS256), &claims, &self.encoding)
    }

    /// Whether `token` is a valid, unexpired access token of a login that
    /// has not ended.
    #[cfg(test)]
    pub(crate) fn verify(&self, token: &str) -> bool {
        self.verified(token).is_some()
    }

    /// Whether `token` is ours and unexpired but its login has ended:
    /// refreshing cannot help, so the caller is told to sign in again.
    pub(crate) fn ended(&self, token: &str) -> bool {
        jsonwebtoken::decode::<Claims>(token, &self.decoding, &self.validation)
            .is_ok_and(|d| self.lock().contains_key(&d.claims.fam))
    }

    /// The login and identity a valid, unexpired, unrevoked access token
    /// belongs to.
    pub(crate) fn verified(&self, token: &str) -> Option<Login> {
        let data = jsonwebtoken::decode::<Claims>(token, &self.decoding, &self.validation).ok()?;
        (!self.lock().contains_key(&data.claims.fam)).then_some(Login {
            family: data.claims.fam,
            identity: data.claims.mid,
        })
    }

    /// The login `token` belongs to, if it was signed by us. Expiry is not
    /// checked: logout must work with an expired access token too.
    pub(crate) fn family_of(&self, token: &str) -> Option<String> {
        let mut v = self.validation.clone();
        v.validate_exp = false;
        jsonwebtoken::decode::<Claims>(token, &self.decoding, &v)
            .ok()
            .map(|d| d.claims.fam)
    }

    /// Stops every access token of `family` from working.
    pub(crate) fn revoke(&self, family: &str) {
        let now = Instant::now();
        let mut map = self.lock();
        map.retain(|_, until| *until > now);
        // Leeway included: a token is accepted that long past `exp`.
        map.insert(family.to_owned(), now + ACCESS_TTL + Duration::from_secs(5));
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, Instant>> {
        self.revoked
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn signer(seed: u8) -> AccessTokens {
        AccessTokens::new(&[seed; 32]).unwrap()
    }

    #[test]
    fn issue_verify_revoke() {
        let t = signer(1);
        let tok = t.issue("fam1", None).unwrap();
        assert!(t.verify(&tok));
        assert_eq!(t.family_of(&tok).as_deref(), Some("fam1"));
        t.revoke("fam1");
        assert!(!t.verify(&tok));
        assert!(t.verify(&t.issue("fam2", None).unwrap()));
    }

    #[test]
    fn rejects_foreign_expired_and_unsigned_tokens() {
        let t = signer(1);
        assert!(!t.verify(&signer(2).issue("f", None).unwrap()), "other key");
        // Same key, e.g. after a restart or on another instance: accepted.
        assert!(t.verify(&signer(1).issue("f", None).unwrap()));

        let expired = Claims {
            sub: SUBJECT.to_owned(),
            fam: "f".to_owned(),
            mid: None,
            iat: 0,
            exp: unix_now() - 60,
        };
        let tok =
            jsonwebtoken::encode(&Header::new(Algorithm::HS256), &expired, &t.encoding).unwrap();
        assert!(!t.verify(&tok), "expired");
        assert_eq!(t.family_of(&tok).as_deref(), Some("f"));

        // `alg: none` with the signature stripped must not pass.
        let parts: Vec<_> = t
            .issue("f", None)
            .unwrap()
            .split('.')
            .map(str::to_owned)
            .collect();
        let none_header = base64::Engine::encode(
            &base64::engine::general_purpose::URL_SAFE_NO_PAD,
            r#"{"alg":"none","typ":"JWT"}"#,
        );
        assert!(!t.verify(&format!("{none_header}.{}.", parts[1])));
        assert!(!t.verify("garbage"));
    }
}
