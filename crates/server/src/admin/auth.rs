//! Who is calling the admin API: the extractors ([`Caller`], [`Admin`],
//! [`Customer`]) that check a personal access token or a console session,
//! look the member up, and apply a token's scopes.

use std::sync::Arc;

use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use axum::http::{HeaderMap, Method, header};
use fastllm_core::access::{AccountKind, AccountRole, Area, PlatformRole, allowed};

use super::cookies::{cookie, is_safe, same_origin};
use super::error::{AdminError, BAD_TOKEN, SESSION_EXPIRED, UNAUTHORIZED};
use super::login::short;
use super::{area_of, session};
use crate::state::AppState;

/// Extractor that admits only requests carrying a personal access token
/// or a valid access token cookie. Remembers who it was and from where, for the audit
/// log.
#[derive(Debug, Clone)]
pub(crate) struct Admin {
    pub(crate) actor: fastllm_store::Actor,
    pub(crate) ip: Option<String>,
    /// The tool: `web` for the console's login cookies, `api` or `cli`
    /// for a personal access token.
    pub(crate) source: fastllm_store::Source,
    /// The caller's User-Agent, for the audit log.
    pub(crate) client: Option<String>,
    /// What the caller may do.
    pub(crate) role: PlatformRole,
    /// The membership acting, if anyone signed in: `(id, username)`.
    pub(crate) member: Option<(i64, String)>,
    /// The identity signed in; `None` only for someone who has not
    /// signed in (a failed login, an anonymous invitation).
    pub(crate) identity: Option<i64>,
    /// The console login (refresh token family) the request came with;
    /// `None` for an access token or someone not signed in.
    pub(crate) login: Option<String>,
}

impl Admin {
    pub(crate) fn require_owner(&self) -> Result<(), AdminError> {
        if self.role == PlatformRole::Owner {
            Ok(())
        } else {
            Err(AdminError::Forbidden(
                "only platform owners may access this".into(),
            ))
        }
    }

    /// Refuses unless the caller may read (`write == false`) or change
    /// `area`.
    pub(crate) fn require(&self, area: Area, write: bool) -> Result<(), AdminError> {
        if allowed(self.role, area, write) {
            Ok(())
        } else {
            Err(AdminError::Forbidden(format!(
                "your role ({}) may not {} this",
                self.role.as_str(),
                if write { "change" } else { "see" }
            )))
        }
    }

    /// Someone who did not sign in, for the audit log of failed logins.
    pub(super) fn anonymous(ip: Option<String>, headers: &HeaderMap) -> Self {
        Self {
            actor: fastllm_store::Actor::Anonymous,
            ip,
            source: fastllm_store::Source::Web,
            client: user_agent(headers),
            role: PlatformRole::Viewer,
            member: None,
            identity: None,
            login: None,
        }
    }
}

/// The platform role of a member record, if they are a platform member.
fn platform_role(m: &fastllm_store::MemberRecord) -> Option<PlatformRole> {
    use fastllm_store::MemberRole as R;
    if !m.platform {
        return None;
    }
    match m.role {
        R::Owner => Some(PlatformRole::Owner),
        R::Operator => Some(PlatformRole::Operator),
        R::Viewer => Some(PlatformRole::Viewer),
        R::Admin | R::Member => None,
    }
}

/// The role of a customer member in their account, if they are one.
pub(crate) fn account_role(m: &fastllm_store::MemberRecord) -> Option<AccountRole> {
    use fastllm_store::MemberRole as R;
    if m.platform {
        return None;
    }
    match m.role {
        R::Owner => Some(AccountRole::Owner),
        R::Admin => Some(AccountRole::Admin),
        R::Member => Some(AccountRole::Member),
        R::Viewer => Some(AccountRole::Viewer),
        R::Operator => None,
    }
}

/// A customer signed in, acting in one of their accounts: the one the
/// request names in [`ACCOUNT_HEADER`] (an access token names its own).
#[derive(Debug, Clone)]
pub(crate) struct Customer {
    /// For the audit log. Its platform role is never consulted: what a
    /// customer may do is [`Customer::role`] in [`Customer::account`].
    pub(crate) by: Admin,
    /// The membership.
    pub(crate) id: i64,
    pub(crate) identity: i64,
    pub(crate) account: i64,
    pub(crate) kind: AccountKind,
    pub(crate) role: AccountRole,
}

impl Customer {
    /// Refuses unless the member may do `action` in their account.
    pub(crate) fn require(
        &self,
        action: fastllm_core::access::PortalAction,
    ) -> Result<(), AdminError> {
        if fastllm_core::access::account_allows(self.role, self.kind, action) {
            Ok(())
        } else if self.kind == AccountKind::Personal {
            Err(AdminError::Forbidden(
                "a personal account has no other members; make it a team first".into(),
            ))
        } else {
            Err(AdminError::Forbidden(format!(
                "your role in this account ({}) may not do this",
                self.role.as_str()
            )))
        }
    }
}

/// The header naming the account a customer acts in: browsers keep one
/// per tab, so tabs can be in different accounts at once.
pub(crate) const ACCOUNT_HEADER: &str = "x-fastllm-account";

/// Someone signed in who is in no account here: a customer with no
/// membership in the account asked for (or none at all), on routes that
/// need no account (`/me`, accepting an invitation).
#[derive(Debug, Clone)]
pub(crate) struct Person {
    pub(crate) identity: i64,
    /// For the audit log.
    pub(crate) by: Admin,
    /// Whether the login came from a console session, not an access
    /// token: only sessions change passwords or accept invitations.
    pub(crate) session: bool,
}

/// Whoever is signed in: a platform caller, a customer in an account, or
/// a customer in none (no account named, or not a member of it).
#[derive(Debug, Clone)]
pub(crate) enum Caller {
    Platform(Admin),
    Customer(Customer),
    Person(Person),
}

impl Caller {
    /// The membership acting, if any: `(id, username)`.
    pub(crate) fn member(&self) -> Option<&(i64, String)> {
        match self {
            Self::Platform(a) => a.member.as_ref(),
            Self::Customer(c) => c.by.member.as_ref(),
            Self::Person(_) => None,
        }
    }

    pub(crate) fn audit_as(&self) -> &Admin {
        match self {
            Self::Platform(a) => a,
            Self::Customer(c) => &c.by,
            Self::Person(p) => &p.by,
        }
    }

    /// The identity signed in. Every caller is someone: a session or a
    /// personal access token always names one.
    pub(crate) fn identity(&self) -> Result<i64, AdminError> {
        match self {
            Self::Platform(a) => a.identity.ok_or(UNAUTHORIZED),
            Self::Customer(c) => Ok(c.identity),
            Self::Person(p) => Ok(p.identity),
        }
    }
}

impl FromRequestParts<Arc<AppState>> for Caller {
    type Rejection = AdminError;

    async fn from_request_parts(
        parts: &mut Parts,
        st: &Arc<AppState>,
    ) -> Result<Self, Self::Rejection> {
        let bearer = parts
            .headers
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer "));
        let ip = client_ip(parts);
        let client = user_agent(&parts.headers);
        // A personal access token: who it belongs to, and what it may do
        // on this request.
        let mut via_token: Option<fastllm_store::AccessTokenRecord> = None;
        if let Some(token) = bearer {
            // Scripts, not browsers: no ambient credential to forge.
            if fastllm_store::is_access_token(token) {
                via_token = st
                    .store_access_tokens()
                    .authenticate(token)
                    .await
                    .map_err(AdminError::internal)?;
                if via_token.is_none() {
                    return Err(BAD_TOKEN);
                }
            } else {
                return Err(UNAUTHORIZED);
            }
        }
        let mut family: Option<String> = None;
        let (actor, source, target) = match &via_token {
            Some(t) => {
                scope_check(t, parts.uri.path(), &parts.method)?;
                let source = if parts
                    .headers
                    .get("x-fastllm-client")
                    .is_some_and(|v| v.as_bytes() == b"cli")
                {
                    fastllm_store::Source::Cli
                } else {
                    fastllm_store::Source::Api
                };
                (
                    fastllm_store::Actor::AccessToken(t.name.clone()),
                    source,
                    Target::Membership(t.member_id),
                )
            }
            None => {
                if !is_safe(&parts.method) {
                    same_origin(&parts.headers)?;
                }
                let access = cookie(&parts.headers, session::ACCESS_COOKIE);
                let Some(login) = access.and_then(|tok| st.access_tokens.verified(tok)) else {
                    // Ended, not merely expired: refreshing cannot help.
                    if access.is_some_and(|tok| st.access_tokens.ended(tok)) {
                        return Err(SESSION_EXPIRED);
                    }
                    return Err(UNAUTHORIZED);
                };
                // Sessions are people's only. One made with the old
                // shared admin token has ended.
                let Some(id) = login.identity else {
                    return Err(SESSION_EXPIRED);
                };
                // Ended elsewhere: from the devices list, by a new
                // password, on another instance or the command line.
                if !st
                    .refresh_tokens
                    .is_live(&login.family)
                    .await
                    .map_err(AdminError::internal)?
                {
                    st.access_tokens.revoke(&login.family);
                    return Err(SESSION_EXPIRED);
                }
                family = Some(login.family.clone());
                (
                    fastllm_store::Actor::Session(short(&login.family).to_owned()),
                    // Only the console gets login cookies.
                    fastllm_store::Source::Web,
                    Target::Identity(id, requested_account(&parts.headers)?),
                )
            }
        };
        // A token's owner gone or disabled: the token is no good, rather
        // than a login that ended.
        let by_api_key = via_token.is_some();
        let gone = move || {
            if by_api_key {
                BAD_TOKEN
            } else {
                SESSION_EXPIRED
            }
        };
        let members = st.members();
        fn found<T>(
            r: Result<T, fastllm_store::StoreError>,
            gone: impl Fn() -> AdminError,
        ) -> Result<T, AdminError> {
            match r {
                Ok(v) => Ok(v),
                Err(fastllm_store::StoreError::NotFound(_)) => Err(gone()),
                Err(e) => Err(AdminError::internal(e)),
            }
        }
        // Looked up on every request, so a disabled, demoted or removed
        // member loses access at once, not when their token expires.
        let (identity, membership) = match target {
            Target::Membership(m) => {
                let m = found(members.get(m).await, gone)?;
                (found(members.identity(m.identity_id).await, gone)?, Some(m))
            }
            Target::Identity(id, account) => {
                let identity = found(members.identity(id).await, gone)?;
                let platform = members
                    .platform_account()
                    .await
                    .map_err(AdminError::internal)?;
                // A platform identity is always in the platform; a
                // customer in the account the request names, if any.
                let account = match account {
                    Some(a) => Some(a),
                    None if members
                        .is_platform_identity(id)
                        .await
                        .map_err(AdminError::internal)? =>
                    {
                        Some(platform)
                    }
                    None => None,
                };
                let m = match account {
                    Some(a) => members
                        .membership(id, a)
                        .await
                        .map_err(AdminError::internal)?,
                    None => None,
                };
                (identity, m)
            }
        };
        if !identity.enabled {
            return Err(gone());
        }
        let by = |role, member: Option<&fastllm_store::MemberRecord>| Admin {
            actor: actor.clone(),
            ip: ip.clone(),
            source,
            client: client.clone(),
            role,
            member: member.map(|m| (m.id, identity.username.clone())),
            identity: Some(identity.id),
            login: family.clone(),
        };
        let person = || {
            Self::Person(Person {
                identity: identity.id,
                by: by(PlatformRole::Viewer, None),
                session: via_token.is_none(),
            })
        };
        let Some(m) = membership.filter(|m| m.enabled) else {
            // An access token is bound to its membership: without it the
            // token is no good. A session is still someone, just not in
            // that account.
            if by_api_key {
                return Err(gone());
            }
            return Ok(person());
        };
        if let Some(role) = platform_role(&m) {
            return Ok(Self::Platform(by(role, Some(&m))));
        }
        match account_role(&m) {
            Some(role) => Ok(Self::Customer(Customer {
                by: by(PlatformRole::Viewer, Some(&m)),
                id: m.id,
                identity: identity.id,
                account: m.account_id,
                kind: m.kind,
                role,
            })),
            None => Ok(person()),
        }
    }
}

/// Who a credential names: an access token's membership, or a session's
/// identity and the account the request asks for.
enum Target {
    Membership(i64),
    Identity(i64, Option<i64>),
}

/// The account a request names in [`ACCOUNT_HEADER`], if any.
fn requested_account(headers: &HeaderMap) -> Result<Option<i64>, AdminError> {
    match headers.get(ACCOUNT_HEADER) {
        None => Ok(None),
        Some(v) => v
            .to_str()
            .ok()
            .and_then(|v| v.trim().parse().ok())
            .map(Some)
            .ok_or_else(|| {
                AdminError::BadRequest(format!("{ACCOUNT_HEADER} must be an account id"))
            }),
    }
}

/// What a personal access token may reach on `path` (with `/api/admin`
/// stripped). `None`: never, e.g. minting more access tokens or changing the
/// password. `Some(None)`: always (who am I, gateway status). Else the
/// area and whether the request changes it, which the token's scopes
/// must allow. The owner's role is checked as well, as for a session.
fn token_reach(path: &str, method: &Method) -> Option<Option<(Area, bool)>> {
    let p = path.trim_start_matches('/');
    let write = !is_safe(method);
    // Who am I, and the account I pay from: one's own, never another's.
    if p == "info" || (matches!(p, "me" | "me/account") && !write) {
        return Some(None);
    }
    if p == "me"
        || p.starts_with("me/")
        || p.starts_with("session")
        || p == "setup"
        || p == "signup"
        || p.starts_with("invites/")
    {
        return None;
    }
    if let Some(rest) = p.strip_prefix("portal/") {
        let first = rest.split('/').next().unwrap_or("");
        return match first {
            "account" | "membership" => Some(None),
            "wallet" => Some(Some((Area::Accounts, write))),
            "api-keys" => Some(Some((Area::ApiKeys, write))),
            // `logins` suggests and checks usernames for adding members.
            // The team's history is mostly who joined, left and changed.
            "members" | "invites" | "logins" | "history" => Some(Some((Area::Members, write))),
            "logs" | "reports" | "usage" => Some(Some((Area::Logs, write))),
            "settings" => Some(Some((Area::Settings, write))),
            _ => None,
        };
    }
    area_of(path, method).map(Some)
}

/// Refuses a personal access token on a request its scopes do not cover.
fn scope_check(
    t: &fastllm_store::AccessTokenRecord,
    path: &str,
    method: &Method,
) -> Result<(), AdminError> {
    let scopes = fastllm_core::access::Scopes::parse(&t.scopes).map_err(AdminError::internal)?;
    match token_reach(path, method) {
        Some(None) => Ok(()),
        Some(Some((area, write))) if scopes.allows(area, write) => Ok(()),
        Some(Some((area, write))) => Err(AdminError::Forbidden(format!(
            "this access token may not {} {}; give it the {}:{} scope",
            if write { "change" } else { "see" },
            area.as_str(),
            area.as_str(),
            if write { "write" } else { "read" }
        ))),
        None => Err(AdminError::Forbidden(
            "access tokens cannot do this; sign in to the console".into(),
        )),
    }
}

impl FromRequestParts<Arc<AppState>> for Admin {
    type Rejection = AdminError;

    async fn from_request_parts(
        parts: &mut Parts,
        st: &Arc<AppState>,
    ) -> Result<Self, Self::Rejection> {
        match Caller::from_request_parts(parts, st).await? {
            Caller::Platform(a) => Ok(a),
            Caller::Customer(_) | Caller::Person(_) => Err(AdminError::Forbidden(
                "this is the platform's console; your account's is the portal".into(),
            )),
        }
    }
}

impl FromRequestParts<Arc<AppState>> for Customer {
    type Rejection = AdminError;

    async fn from_request_parts(
        parts: &mut Parts,
        st: &Arc<AppState>,
    ) -> Result<Self, Self::Rejection> {
        match Caller::from_request_parts(parts, st).await? {
            Caller::Customer(c) => Ok(c),
            Caller::Platform(_) => Err(AdminError::Forbidden(
                "the portal is for customer accounts' members; sign in as one".into(),
            )),
            Caller::Person(_) => Err(AdminError::Forbidden(format!(
                "name an account you are a member of in {ACCOUNT_HEADER}"
            ))),
        }
    }
}

/// The request's User-Agent, if it sent a readable one.
pub(super) fn user_agent(headers: &HeaderMap) -> Option<String> {
    headers
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned)
}

/// Extracts [`client_ip`] for handlers that are not behind [`Admin`],
/// and [`limit_key`] for counting their attempts.
pub(crate) struct Peer {
    /// What the audit log records.
    pub(crate) ip: Option<String>,
    /// What sign-in attempts are counted by.
    pub(crate) limit: Option<String>,
}

impl<S: Send + Sync> FromRequestParts<S> for Peer {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Self::Rejection> {
        Ok(Self {
            ip: client_ip(parts),
            limit: limit_key(parts),
        })
    }
}

/// The address to count a client's sign-in attempts by. Unlike
/// [`client_ip`], which records what the client claims, this one cannot
/// be picked by the client: the TCP peer, unless that peer is a reverse
/// proxy on this machine or the private network, in which case the
/// address that proxy saw (the last `X-Forwarded-For` hop, the one it
/// added). Anyone else's `X-Forwarded-For` is ignored.
pub(crate) fn limit_key(parts: &Parts) -> Option<String> {
    let peer = parts
        .extensions
        .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
        .map(|c| c.0.ip());
    let proxied = peer.is_some_and(|ip| match ip {
        std::net::IpAddr::V4(v4) => v4.is_loopback() || v4.is_private() || v4.is_link_local(),
        std::net::IpAddr::V6(v6) => {
            v6.is_loopback() || v6.is_unique_local() || v6.is_unicast_link_local()
        }
    });
    let forwarded = proxied
        .then(|| {
            parts
                .headers
                .get_all("x-forwarded-for")
                .iter()
                .filter_map(|v| v.to_str().ok())
                .flat_map(|v| v.split(','))
                .map(str::trim)
                .rfind(|v| !v.is_empty())
                .and_then(|v| v.parse::<std::net::IpAddr>().ok())
        })
        .flatten();
    forwarded.or(peer).map(|ip| ip.to_string())
}

/// The client's address: the first `X-Forwarded-For` hop when a reverse
/// proxy set one, else the TCP peer (when the server was started with
/// connection info).
pub(crate) fn client_ip(parts: &Parts) -> Option<String> {
    let forwarded = parts
        .headers
        .get("x-forwarded-for")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(',').next())
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_owned);
    forwarded.or_else(|| {
        parts
            .extensions
            .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
            .map(|c| c.0.ip().to_string())
    })
}
