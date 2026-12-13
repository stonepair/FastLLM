//! Console permissions for platform members ([`PlatformRole`]) and
//! customer account members ([`AccountRole`]).
//!
//! The admin API is split into areas; a role may read or write each. The
//! table is the whole policy: handlers name their area and whether they
//! change something, and ask [`allowed`].

/// A part of the admin API.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Area {
    /// Upstreams, their upstream keys, and upstream groups.
    Upstreams,
    /// Customer accounts, their balances and quotas.
    Accounts,
    /// API keys.
    ApiKeys,
    /// Model prices.
    Prices,
    /// Request logs, usage and the audit log.
    Logs,
    /// The platform's own members.
    Members,
    /// The platform's settings (`crate::settings`).
    Settings,
}

impl Area {
    pub const ALL: [Self; 7] = [
        Self::Upstreams,
        Self::Accounts,
        Self::ApiKeys,
        Self::Prices,
        Self::Logs,
        Self::Members,
        Self::Settings,
    ];

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Upstreams => "upstreams",
            Self::Accounts => "accounts",
            Self::ApiKeys => "api_keys",
            Self::Prices => "prices",
            Self::Logs => "logs",
            Self::Members => "members",
            Self::Settings => "settings",
        }
    }

    #[must_use]
    pub fn from_name(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|a| a.as_str() == s)
    }
}

/// What a personal access token may do: read some areas, change some.
/// It never reaches past its owner's role, which is checked as well:
/// what a request may do is the role's permissions within the token's
/// scopes, so demoting someone narrows their tokens at once.
///
/// Written `api_keys:write,logs:read`; `write` implies `read`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Scopes {
    read: std::collections::BTreeSet<Area>,
    write: std::collections::BTreeSet<Area>,
}

/// Why a scope list was refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ScopeError {
    #[error("unknown scope `{0}`; expected an area and read or write, e.g. api_keys:write")]
    Unknown(String),
    #[error("a token needs at least one scope")]
    Empty,
}

impl Scopes {
    /// Parses `api_keys:write,logs:read` (commas or spaces between).
    ///
    /// # Errors
    /// An unknown area or access, or no scope at all.
    pub fn parse(s: &str) -> Result<Self, ScopeError> {
        let mut out = Self::default();
        for part in s.split([',', ' ']).map(str::trim).filter(|p| !p.is_empty()) {
            let (area, access) = part
                .split_once(':')
                .ok_or_else(|| ScopeError::Unknown(part.to_owned()))?;
            let area = Area::from_name(area).ok_or_else(|| ScopeError::Unknown(part.to_owned()))?;
            match access {
                "read" => {
                    out.read.insert(area);
                }
                "write" => {
                    out.write.insert(area);
                }
                _ => return Err(ScopeError::Unknown(part.to_owned())),
            }
        }
        if out.read.is_empty() && out.write.is_empty() {
            return Err(ScopeError::Empty);
        }
        // Writing an area includes reading it.
        let written: Vec<Area> = out.write.iter().copied().collect();
        out.read.retain(|a| !written.contains(a));
        Ok(out)
    }

    /// Whether the token may read (`write == false`) or change `area`.
    #[must_use]
    pub fn allows(&self, area: Area, write: bool) -> bool {
        self.write.contains(&area) || (!write && self.read.contains(&area))
    }

    /// The scopes as stored, in area order: `api_keys:write,logs:read`.
    #[must_use]
    pub fn to_text(&self) -> String {
        let mut parts: Vec<(Area, &str)> = self
            .read
            .iter()
            .map(|a| (*a, "read"))
            .chain(self.write.iter().map(|a| (*a, "write")))
            .collect();
        parts.sort();
        parts
            .iter()
            .map(|(a, w)| format!("{}:{w}", a.as_str()))
            .collect::<Vec<_>>()
            .join(",")
    }

    /// Each scope as `(area, write)`.
    pub fn iter(&self) -> impl Iterator<Item = (Area, bool)> + '_ {
        self.read
            .iter()
            .map(|a| (*a, false))
            .chain(self.write.iter().map(|a| (*a, true)))
    }
}

/// What a signed-in caller is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlatformRole {
    /// Everything.
    Owner,
    /// Customers and their API keys, billing and prices; may look at
    /// upstreams and logs, but not change upstreams or members.
    Operator,
    /// Read only.
    Viewer,
}

impl PlatformRole {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Owner => "owner",
            Self::Operator => "operator",
            Self::Viewer => "viewer",
        }
    }
}

/// Whether a customer member with `role` in an account of `kind` may read
/// or change `area` there at all, which bounds the scopes their access
/// API keys may be given. The portal's handlers check each request in
/// detail; this only says what is worth granting.
#[must_use]
pub fn customer_can(role: AccountRole, kind: AccountKind, area: Area, write: bool) -> bool {
    use PortalAction as A;
    let can = |a| account_allows(role, kind, a);
    match (area, write) {
        // Everyone sees their own API keys and requests.
        (Area::ApiKeys | Area::Logs, false) => true,
        (Area::ApiKeys, true) => can(A::WriteOwnApiKeys),
        (Area::Members, false) => can(A::SeeMembers),
        (Area::Members, true) => can(A::ManageMembers),
        // Every member sees the account's settings.
        (Area::Settings, false) => true,
        (Area::Settings, true) => can(A::ManageSettings),
        // The account's billing, groups and prices are the platform's.
        _ => false,
    }
}

/// Whether `role` may read (`write == false`) or change `area`.
#[must_use]
pub fn allowed(role: PlatformRole, area: Area, write: bool) -> bool {
    match role {
        PlatformRole::Owner => true,
        PlatformRole::Viewer => !write,
        PlatformRole::Operator => match area {
            Area::Accounts | Area::ApiKeys | Area::Prices => true,
            Area::Upstreams | Area::Logs => !write,
            // Operators see who else operates, but cannot add or change
            // anyone: that would be a way to make themselves owner.
            Area::Members => !write,
            // The gateway's own settings (signup, billing, retention) are
            // the owners'.
            Area::Settings => !write,
        },
    }
}

/// What kind of customer account: one person's, or a team's. Both use
/// the same billing rules. Team accounts may have members beyond their owner.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AccountKind {
    #[default]
    Personal,
    Team,
}

impl AccountKind {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Personal => "personal",
            Self::Team => "team",
        }
    }

    #[must_use]
    pub fn from_name(s: &str) -> Option<Self> {
        match s {
            "personal" => Some(Self::Personal),
            "team" => Some(Self::Team),
            _ => None,
        }
    }
}

/// A customer's role within an account. The platform controls the
/// account's billing, balance, quota and groups.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountRole {
    /// Everything in the account, including other owners.
    Owner,
    /// Members (but not owners) and every API key in the account.
    Admin,
    /// Their own API keys.
    Member,
    /// Reads the account's API keys and usage.
    Viewer,
}

impl AccountRole {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Owner => "owner",
            Self::Admin => "admin",
            Self::Member => "member",
            Self::Viewer => "viewer",
        }
    }
}

/// What a customer member does in the portal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PortalAction {
    /// See every API key in the account, not only one's own.
    SeeAllApiKeys,
    /// Create API keys, and change or delete one's own.
    WriteOwnApiKeys,
    /// Change or delete anyone's API key in the account.
    WriteAllApiKeys,
    /// See the account's members.
    SeeMembers,
    /// Add, change and remove members other than owners, and set their
    /// quotas.
    ManageMembers,
    /// Make, change or remove owners.
    ManageOwners,
    /// Change the account's settings (every member sees them).
    ManageSettings,
    /// Read a team's history: who changed it, its members and its
    /// invitations, and when.
    SeeHistory,
}

/// Whether `role` may do `action` in an account of `kind`. A personal
/// account has one member, its owner, and no one else to see or manage.
#[must_use]
pub fn account_allows(role: AccountRole, kind: AccountKind, action: PortalAction) -> bool {
    use PortalAction as A;
    if kind == AccountKind::Personal
        && matches!(
            action,
            A::SeeMembers | A::ManageMembers | A::ManageOwners | A::SeeHistory
        )
    {
        return false;
    }
    match role {
        AccountRole::Owner => true,
        AccountRole::Admin => action != A::ManageOwners,
        // Everyone in a team sees who else is in it.
        AccountRole::Member => matches!(action, A::WriteOwnApiKeys | A::SeeMembers),
        AccountRole::Viewer => matches!(action, A::SeeAllApiKeys | A::SeeMembers),
    }
}

/// Whose requests a caller may see in the request log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogScope {
    /// Every request: the platform's members.
    All,
    /// One account's: its owners, admins and viewers.
    Account(i64),
    /// One member's own: everyone else.
    Member { account: i64, member: i64 },
}

/// Whose requests member `member` of `account` sees: the account's when
/// their role sees all its API keys, else their own.
#[must_use]
pub fn log_scope(role: AccountRole, kind: AccountKind, account: i64, member: i64) -> LogScope {
    if account_allows(role, kind, PortalAction::SeeAllApiKeys) {
        LogScope::Account(account)
    } else {
        LogScope::Member { account, member }
    }
}

/// The groups in `wanted` that an account allowed `allowed` may not use
/// (both ascending). An API key billed to an account may only be bound to
/// the account's groups, whoever binds it.
#[must_use]
pub fn outside_groups(wanted: &[i64], allowed: &[i64]) -> Vec<i64> {
    wanted
        .iter()
        .copied()
        .filter(|g| allowed.binary_search(g).is_err())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scopes_parse_and_bound_access_tokens() {
        let s = Scopes::parse("api_keys:write, logs:read,api_keys:read").unwrap();
        assert!(s.allows(Area::ApiKeys, true));
        assert!(s.allows(Area::ApiKeys, false), "write implies read");
        assert!(s.allows(Area::Logs, false));
        assert!(!s.allows(Area::Logs, true));
        assert!(!s.allows(Area::Upstreams, false));
        assert_eq!(s.to_text(), "api_keys:write,logs:read");
        assert_eq!(Scopes::parse(&s.to_text()).unwrap(), s);
        assert_eq!(Scopes::parse(""), Err(ScopeError::Empty));
        assert!(matches!(
            Scopes::parse("api_keys:own"),
            Err(ScopeError::Unknown(_))
        ));
        assert!(matches!(
            Scopes::parse("billing:read"),
            Err(ScopeError::Unknown(_))
        ));
    }

    #[test]
    fn customers_grant_what_their_role_reaches() {
        use AccountKind::*;
        use AccountRole::*;
        assert!(customer_can(Member, Team, Area::ApiKeys, true));
        assert!(customer_can(Member, Team, Area::Members, false));
        assert!(!customer_can(Member, Team, Area::Members, true));
        assert!(!customer_can(Member, Team, Area::Accounts, false));
        assert!(customer_can(Admin, Team, Area::Members, true));
        assert!(!customer_can(Viewer, Team, Area::ApiKeys, true));
        assert!(customer_can(Viewer, Team, Area::Members, false));
        assert!(
            !customer_can(Owner, Personal, Area::Members, false),
            "a personal account has nobody else"
        );
        assert!(customer_can(Owner, Personal, Area::ApiKeys, true));
    }

    #[test]
    fn the_account_policy() {
        use AccountKind::*;
        use AccountRole::*;
        use PortalAction::*;
        let all = [
            SeeAllApiKeys,
            WriteOwnApiKeys,
            WriteAllApiKeys,
            SeeMembers,
            ManageMembers,
            ManageOwners,
            ManageSettings,
            SeeHistory,
        ];
        assert!(all.iter().all(|a| account_allows(Owner, Team, *a)));
        assert!(account_allows(Admin, Team, ManageSettings));
        assert!(!account_allows(Member, Team, ManageSettings));
        assert!(!account_allows(Viewer, Team, ManageSettings));
        assert!(
            account_allows(Owner, Personal, ManageSettings),
            "a person sets their own account up"
        );
        assert!(
            !account_allows(Admin, Team, ManageOwners),
            "admins cannot make owners"
        );
        assert!(account_allows(Admin, Team, ManageMembers));
        assert!(account_allows(Member, Team, WriteOwnApiKeys));
        assert!(
            account_allows(Member, Team, SeeMembers),
            "a team's members see who is in it"
        );
        assert!(!account_allows(Member, Team, ManageMembers));
        assert!(
            !account_allows(Member, Team, SeeAllApiKeys),
            "members see their own"
        );
        assert!(!account_allows(Viewer, Team, WriteOwnApiKeys));
        assert!(account_allows(Viewer, Team, SeeAllApiKeys));
        for a in [SeeMembers, ManageMembers, ManageOwners] {
            assert!(!account_allows(Owner, Personal, a), "{a:?}");
        }
        assert!(account_allows(Owner, Personal, WriteAllApiKeys));
        assert!(account_allows(Admin, Team, SeeHistory));
        for r in [Member, Viewer] {
            assert!(!account_allows(r, Team, SeeHistory), "{r:?}");
        }
        assert!(!account_allows(Owner, Personal, SeeHistory));
    }

    #[test]
    fn who_sees_which_requests() {
        use AccountKind::*;
        use AccountRole::*;
        assert_eq!(log_scope(Viewer, Team, 1, 7), LogScope::Account(1));
        assert_eq!(
            log_scope(Member, Team, 1, 7),
            LogScope::Member {
                account: 1,
                member: 7
            }
        );
        assert_eq!(log_scope(Owner, Personal, 1, 7), LogScope::Account(1));
    }

    #[test]
    fn api_keys_stay_inside_their_accounts_groups() {
        assert!(outside_groups(&[1, 3], &[1, 2, 3]).is_empty());
        assert_eq!(outside_groups(&[1, 4], &[1, 2, 3]), [4]);
        assert_eq!(outside_groups(&[2], &[]), [2]);
    }

    #[test]
    fn the_policy() {
        use Area::*;
        use PlatformRole::*;
        for area in Area::ALL {
            assert!(allowed(Owner, area, true));
            assert!(allowed(Viewer, area, false));
            assert!(!allowed(Viewer, area, true));
            assert!(allowed(Operator, area, false));
        }
        assert!(allowed(Operator, Accounts, true));
        assert!(allowed(Operator, ApiKeys, true));
        assert!(allowed(Operator, Prices, true));
        assert!(
            !allowed(Operator, Upstreams, true),
            "no upstream or key changes"
        );
        assert!(!allowed(Operator, Members, true), "no escalation");
        assert!(
            !allowed(Operator, Settings, true),
            "the gateway is the owners'"
        );
    }
}
