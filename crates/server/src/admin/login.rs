//! Console sign-in: logging in, first-run setup, signing up, refreshing
//! and ending a session, and the limit on sign-in attempts.

use std::sync::{Arc, LazyLock};
use std::time::Duration;

use axum::Json;
use axum::extract::State;
use axum::extract::rejection::JsonRejection;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use fastllm_core::access::PlatformRole;
use fastllm_store::Rotation;
use redis::Script;
use serde::{Deserialize, Serialize};

use super::auth::{Admin, Peer, user_agent};
use super::cookies::{clearing_tokens, cookie, same_origin, with_tokens};
use super::error::{AdminError, SESSION_EXPIRED};
use super::{audit, members, session};
use crate::state::AppState;

/// Body of `POST /api/admin/session`: a member's username and password.
/// The console signs in with nothing else; scripts use personal access
/// tokens (`Authorization: Bearer`), not browser sessions.
#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub(crate) struct LoginRequest {
    username: String,
    password: String,
}

/// `GET /api/admin/setup`: whether the console still needs its first
/// administrator.
#[derive(Debug, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct SetupState {
    /// No platform member exists yet: the console offers to create one.
    needed: bool,
    /// Anyone may sign up for a personal account (the `signup` setting).
    signup: bool,
}

/// Body of `POST /api/admin/setup`: the first administrator, an owner.
#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub(crate) struct SetupRequest {
    username: String,
    password: String,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    display_name: Option<String>,
}

/// Who a login is for, once the credentials checked out.
pub(super) struct Principal {
    pub(super) identity: (i64, String),
}

/// Checks the credentials of a login request. Signing in proves who
/// someone is, not which account they act in: that is per request.
async fn authenticate(st: &AppState, body: &LoginRequest) -> Result<Option<Principal>, AdminError> {
    let found = st
        .members()
        .for_login(&body.username)
        .await
        .map_err(AdminError::internal)?;
    // The same work whether or not the identity exists.
    let ok = fastllm_core::password::verify_or_dummy(
        &body.password,
        found.as_ref().map(|(_, h)| h.as_str()),
    );
    let Some((i, _)) = found.filter(|_| ok) else {
        return Ok(None);
    };
    // A correct password for a disabled identity is refused like a wrong
    // one.
    if !i.enabled {
        return Ok(None);
    }
    Ok(Some(Principal {
        identity: (i.id, i.username),
    }))
}

/// Checks the credentials and starts a login.
pub(super) async fn login(
    State(st): State<Arc<AppState>>,
    Peer { ip, limit }: Peer,
    headers: HeaderMap,
    body: Result<Json<LoginRequest>, JsonRejection>,
) -> Result<Response, AdminError> {
    same_origin(&headers)?;
    let Json(body) = body.map_err(|e| AdminError::BadRequest(e.body_text()))?;
    st.login_limiter.attempt(limit.as_deref()).await?;
    st.login_limiter.check_name(&body.username).await?;
    let Some(who_in) = authenticate(&st, &body).await? else {
        let counted = st.login_limiter.failed(&body.username).await;
        tracing::warn!(
            ip = ip.as_deref().unwrap_or("-"),
            username = %body.username,
            "admin login failed"
        );
        let who = Admin::anonymous(ip, &headers);
        audit(
            &st,
            &who,
            "session.login_failed",
            "session",
            None,
            None,
            Some(serde_json::json!({ "username": body.username })),
        )
        .await;
        counted?;
        return Err(AdminError::Unauthorized("bad_credentials"));
    };
    start_session(&st, ip, &headers, who_in).await
}

/// Issues the token pair for a member who just proved who they are.
pub(super) async fn start_session(
    st: &AppState,
    ip: Option<String>,
    headers: &HeaderMap,
    who_in: Principal,
) -> Result<Response, AdminError> {
    let (id, name) = who_in.identity.clone();
    let (refresh_token, family) = st
        .refresh_tokens
        .issue(
            &fastllm_store::identity_subject(id),
            &device(ip.as_deref(), headers),
            session::REFRESH_IDLE,
            session::REFRESH_MAX,
        )
        .await
        .map_err(AdminError::internal)?;
    st.members()
        .touch_login(id)
        .await
        .map_err(AdminError::internal)?;
    tracing::info!(login = %short(&family), identity = %name, "logged in");
    let who = Admin {
        actor: fastllm_store::Actor::Session(short(&family).to_owned()),
        ip,
        source: fastllm_store::Source::Web,
        client: user_agent(headers),
        role: PlatformRole::Viewer,
        member: None,
        identity: Some(id),
        login: None,
    };
    audit(st, &who, "session.login", "session", None, None, None).await;
    with_tokens(st, headers, &family, Some(id), &refresh_token)
}

/// `GET /api/admin/setup`.
pub(super) async fn setup_state(
    State(st): State<Arc<AppState>>,
) -> Result<Json<SetupState>, AdminError> {
    let has = st
        .members()
        .platform_has_members()
        .await
        .map_err(AdminError::internal)?;
    Ok(Json(SetupState {
        needed: !has,
        signup: st.signup_open(),
    }))
}

/// `POST /api/admin/setup`: creates the first administrator, an owner,
/// and signs them in. Only while the platform has no member at all;
/// after that, owners add the rest, and a locked-out platform is
/// recovered on the server with `fastllm admin`.
///
/// Anyone who reaches the console before it is set up can claim it, as
/// with any first-run page: set it up right after the first start, or
/// create the owner with `fastllm admin create` before exposing it.
pub(super) async fn setup(
    State(st): State<Arc<AppState>>,
    Peer { ip, limit }: Peer,
    headers: HeaderMap,
    body: Result<Json<SetupRequest>, JsonRejection>,
) -> Result<Response, AdminError> {
    same_origin(&headers)?;
    let Json(body) = body.map_err(|e| AdminError::BadRequest(e.body_text()))?;
    st.login_limiter.attempt(limit.as_deref()).await?;
    let members = st.members();
    let hashed = fastllm_core::password::hash(&body.password).map_err(|e| match e {
        fastllm_core::password::PasswordError::Length => AdminError::BadRequest(e.to_string()),
        fastllm_core::password::PasswordError::Hash => AdminError::internal(e),
    })?;
    let platform = members
        .platform_account()
        .await
        .map_err(AdminError::internal)?;
    // Checked and created in one step, so two first visitors cannot both
    // become owner.
    let id = members
        .create_first(
            platform,
            &body.username,
            body.display_name.as_deref(),
            &hashed,
        )
        .await
        .map_err(|e| match e {
            fastllm_store::StoreError::Invalid(m) => AdminError::BadRequest(m),
            fastllm_store::StoreError::AlreadySetUp => AdminError::Conflict(e.to_string()),
            other => AdminError::internal(other),
        })?;
    let m = members.get(id).await.map_err(AdminError::internal)?;
    tracing::info!(member = %m.username, "first administrator created");
    let who = Admin {
        actor: fastllm_store::Actor::Anonymous,
        ip: ip.clone(),
        source: fastllm_store::Source::Web,
        client: user_agent(&headers),
        role: PlatformRole::Owner,
        member: Some((m.id, m.username.clone())),
        identity: Some(m.identity_id),
        login: None,
    };
    audit(
        &st,
        &who,
        "member.create",
        "member",
        Some(id),
        None,
        Some(serde_json::json!({
            "username": m.username, "role": "owner", "setup": true
        })),
    )
    .await;
    start_session(
        &st,
        ip,
        &headers,
        Principal {
            identity: (m.identity_id, m.username),
        },
    )
    .await
}

/// Body of `POST /api/admin/signup`: a new identity, which gets a
/// personal account of the same name.
#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub(crate) struct SignupRequest {
    username: String,
    password: String,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    display_name: Option<String>,
}

/// `POST /api/admin/signup`: creates an identity and its personal
/// account, and signs it in. Only when the gateway allows signing up
/// (the `signup` setting); an invitation lets anyone in regardless (see
/// [`super::invites::accept`]).
pub(super) async fn signup(
    State(st): State<Arc<AppState>>,
    Peer { ip, limit }: Peer,
    headers: HeaderMap,
    body: Result<Json<SignupRequest>, JsonRejection>,
) -> Result<Response, AdminError> {
    same_origin(&headers)?;
    if !st.signup_open() {
        return Err(AdminError::Forbidden(
            "signing up is closed on this gateway; ask for an invitation".into(),
        ));
    }
    let Json(body) = body.map_err(|e| AdminError::BadRequest(e.body_text()))?;
    st.login_limiter.attempt(limit.as_deref()).await?;
    let hashed = members::hash(&body.password)?;
    let m = st
        .members()
        .sign_up(&body.username, body.display_name.as_deref(), &hashed)
        .await
        .map_err(super::error::store_error)?;
    st.reload_billing().await.map_err(AdminError::internal)?;
    let who = Admin {
        actor: fastllm_store::Actor::Anonymous,
        ip: ip.clone(),
        source: fastllm_store::Source::Web,
        client: user_agent(&headers),
        role: PlatformRole::Viewer,
        member: Some((m.id, m.username.clone())),
        identity: Some(m.identity_id),
        login: None,
    };
    audit(
        &st,
        &who,
        "user.signup",
        "user",
        Some(m.account_id),
        None,
        Some(serde_json::json!({ "username": m.username, "account": m.account_name })),
    )
    .await;
    start_session(
        &st,
        ip,
        &headers,
        Principal {
            identity: (m.identity_id, m.username),
        },
    )
    .await
}

/// Exchanges the refresh token for a new pair.
pub(super) async fn refresh(
    State(st): State<Arc<AppState>>,
    Peer { ip, .. }: Peer,
    headers: HeaderMap,
) -> Result<Response, AdminError> {
    same_origin(&headers)?;
    let Some(presented) = cookie(&headers, session::REFRESH_COOKIE) else {
        return Err(SESSION_EXPIRED);
    };
    let rotation = st
        .refresh_tokens
        .rotate(
            presented,
            None,
            &device(ip.as_deref(), &headers),
            session::REFRESH_IDLE,
            session::REFRESH_GRACE,
        )
        .await
        .map_err(AdminError::internal)?;
    match rotation {
        Rotation::Rotated {
            token,
            family,
            subject,
        } => {
            // A login lives as long as its identity may sign in.
            let identity = match fastllm_store::subject_identity(&subject) {
                Some(id) => {
                    let ok = st
                        .members()
                        .identity(id)
                        .await
                        .ok()
                        .is_some_and(|i| i.enabled);
                    if !ok {
                        return Ok(clearing_tokens(SESSION_EXPIRED.into_response(), &headers));
                    }
                    Some(id)
                }
                None => return Ok(clearing_tokens(SESSION_EXPIRED.into_response(), &headers)),
            };
            with_tokens(&st, &headers, &family, identity, &token)
        }
        // Another tab already rotated and the browser holds its new
        // cookies. Leave them alone: clearing them here would log both
        // tabs out.
        Rotation::Stale => Err(AdminError::RefreshConflict),
        Rotation::Reused { family } => {
            st.access_tokens.revoke(&family);
            let who = Admin {
                actor: fastllm_store::Actor::Session(short(&family).to_owned()),
                ..Admin::anonymous(ip, &headers)
            };
            audit(
                &st,
                &who,
                "session.token_reused",
                "session",
                None,
                None,
                None,
            )
            .await;
            tracing::warn!(
                login = %short(&family),
                "refresh token reused after rotation; login revoked (possible theft)"
            );
            Ok(clearing_tokens(SESSION_EXPIRED.into_response(), &headers))
        }
        Rotation::Invalid => Ok(clearing_tokens(SESSION_EXPIRED.into_response(), &headers)),
    }
}

/// Ends the login. Always succeeds, so stale cookies can be cleared.
pub(super) async fn logout(
    State(st): State<Arc<AppState>>,
    Peer { ip, .. }: Peer,
    headers: HeaderMap,
) -> Result<Response, AdminError> {
    same_origin(&headers)?;
    // The refresh cookie is scoped to this path, so it is here; fall back
    // to the access token's login when it is missing.
    let family = match cookie(&headers, session::REFRESH_COOKIE) {
        Some(tok) => st
            .refresh_tokens
            .revoke(tok)
            .await
            .map_err(AdminError::internal)?,
        None => None,
    }
    .or_else(|| {
        cookie(&headers, session::ACCESS_COOKIE).and_then(|t| st.access_tokens.family_of(t))
    });
    if let Some(family) = family {
        st.access_tokens.revoke(&family);
        tracing::info!(login = %short(&family), "admin logged out");
        let identity = cookie(&headers, session::ACCESS_COOKIE)
            .and_then(|t| st.access_tokens.verified(t))
            .and_then(|l| l.identity);
        let who = Admin {
            actor: fastllm_store::Actor::Session(short(&family).to_owned()),
            identity,
            ..Admin::anonymous(ip, &headers)
        };
        audit(&st, &who, "session.logout", "session", None, None, None).await;
    }
    Ok(clearing_tokens(
        StatusCode::NO_CONTENT.into_response(),
        &headers,
    ))
}

/// Limits sign-in attempts so passwords cannot be guessed online, without
/// letting one person's guessing lock everyone else out.
///
/// Two counts, each over a fixed one-minute window:
///
/// - per client address: at most [`Self::PER_IP`] attempts of any kind
///   (signing in, setting up, signing up, accepting an invitation with a
///   new login), so one machine cannot try many names;
/// - per username: at most [`Self::FAILURES_PER_NAME`] wrong passwords,
///   so many machines cannot try one name. Once reached, even the right
///   password is refused until the window ends, or the limit would only
///   slow guessing down.
///
/// The address is the TCP peer, or behind a reverse proxy on this
/// machine or the private network, the address that proxy saw (see
/// [`limit_key`](super::auth::limit_key)): a client cannot pick its own.
/// Counts are shared when Redis is configured.
#[derive(Debug, Default)]
pub(crate) struct LoginLimiter {
    by_ip: Windows,
    by_name: Windows,
    redis: Option<crate::redis_state::RedisState>,
}

/// What [`LoginLimiter`] refuses with: try again in this many seconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Limited(pub(crate) u64);

impl LoginLimiter {
    pub(crate) const PER_IP: u32 = 20;
    pub(crate) const FAILURES_PER_NAME: u32 = 5;

    pub(crate) fn new(redis: Option<crate::redis_state::RedisState>) -> Self {
        Self {
            redis,
            ..Self::default()
        }
    }

    /// Counts an attempt from `ip`, refusing past the limit.
    pub(crate) async fn attempt(&self, ip: Option<&str>) -> Result<(), AdminError> {
        self.add("ip", &self.by_ip, ip.unwrap_or("-"), 1, Self::PER_IP)
            .await
    }

    /// Refuses when `username` has had too many wrong passwords lately.
    pub(crate) async fn check_name(&self, username: &str) -> Result<(), AdminError> {
        self.add(
            "name",
            &self.by_name,
            &name_key(username),
            0,
            Self::FAILURES_PER_NAME,
        )
        .await
    }

    /// Records a wrong password and leaves the refusal to the next check.
    pub(crate) async fn failed(&self, username: &str) -> Result<(), AdminError> {
        match self
            .add(
                "name",
                &self.by_name,
                &name_key(username),
                1,
                Self::FAILURES_PER_NAME,
            )
            .await
        {
            Ok(()) | Err(AdminError::RateLimited(_)) => Ok(()),
            Err(error) => Err(error),
        }
    }

    async fn add(
        &self,
        scope: &str,
        memory: &Windows,
        key: &str,
        increment: u32,
        limit: u32,
    ) -> Result<(), AdminError> {
        use sha2::{Digest, Sha256};

        let Some(redis) = &self.redis else {
            return memory.add(key, increment, limit).map_err(AdminError::from);
        };
        let digest = hex::encode(Sha256::digest(key.as_bytes()));
        let script = &*ADD_SCRIPT;
        let key = redis.key(format_args!("login:{scope}:{digest}"));
        let retry: u64 = script
            .key(key)
            .arg(increment)
            .arg(limit)
            .arg(Windows::WINDOW.as_secs())
            .invoke_async(&mut redis.connection())
            .await
            .map_err(AdminError::internal)?;
        if retry == 0 {
            Ok(())
        } else {
            Err(AdminError::RateLimited(retry))
        }
    }
}

/// Fixed-window login attempt counter, shared across replicas.
static ADD_SCRIPT: LazyLock<Script> = LazyLock::new(|| {
    Script::new(
        r"
            local n = tonumber(ARGV[1])
            local limit = tonumber(ARGV[2])
            local count = tonumber(redis.call('GET', KEYS[1]) or 0)
            if n > 0 and count < limit then
                if count == 0 then
                    redis.call('SET', KEYS[1], n, 'EX', ARGV[3])
                else
                    redis.call('INCRBY', KEYS[1], n)
                end
                return 0
            end
            if count >= limit then
                return math.max(1, math.ceil(redis.call('PTTL', KEYS[1]) / 1000))
            end
            return 0
        ",
    )
});

/// Usernames match without regard to case, as they do at sign-in.
fn name_key(username: &str) -> String {
    username.trim().to_lowercase()
}

/// Fixed one-minute windows by key, kept to a bounded number of keys.
#[derive(Debug, Default)]
struct Windows(std::sync::Mutex<std::collections::HashMap<String, (std::time::Instant, u32)>>);

impl Windows {
    const WINDOW: Duration = Duration::from_secs(60);
    /// Past this many keys in one minute, new keys are refused: whoever
    /// sends that many distinct names or addresses is not signing in.
    const MAX_KEYS: usize = 100_000;

    /// Adds `n` to `key`'s count and refuses when it is then over `limit`
    /// (`n == 0` only checks whether it already is).
    fn add(&self, key: &str, n: u32, limit: u32) -> Result<(), Limited> {
        let now = std::time::Instant::now();
        let mut map = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !map.contains_key(key) && map.len() >= Self::MAX_KEYS {
            map.retain(|_, (start, _)| now.duration_since(*start) < Self::WINDOW);
            if map.len() >= Self::MAX_KEYS {
                return Err(Limited(Self::WINDOW.as_secs()));
            }
        }
        let w = map.entry(key.to_owned()).or_insert((now, 0));
        if now.duration_since(w.0) >= Self::WINDOW {
            *w = (now, 0);
        }
        w.1 = w.1.saturating_add(n);
        let over = if n == 0 { w.1 >= limit } else { w.1 > limit };
        if over {
            let left = Self::WINDOW.saturating_sub(now.duration_since(w.0));
            return Err(Limited(left.as_secs().max(1)));
        }
        Ok(())
    }
}

/// Where a login is being used from, for the devices list.
fn device(ip: Option<&str>, headers: &HeaderMap) -> fastllm_store::Device {
    fastllm_store::Device {
        ip: ip.map(str::to_owned),
        user_agent: user_agent(headers),
    }
}

/// A login id prefix for logs: enough to correlate, useless as a token.
pub(super) fn short(family: &str) -> &str {
    family.get(..8).unwrap_or(family)
}
