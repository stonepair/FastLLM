//! Identities and memberships (SQLite migration 0025).
//! Invitations are in [`crate::invites`].
//!
//! An identity is a person who signs in. A membership is what an identity
//! is in one account: its role, its quota over the API keys it creates, and
//! whether it is enabled. An identity has at most one membership per
//! account, and either only the platform's or only customer accounts'.
//! Passwords are hashed in `fastllm_core::password`; this module stores
//! the hash.
//!
//! Identities are in [`identities`], memberships here, and suggested
//! logins and account codes in [`suggest`].

pub(crate) mod identities;
pub(crate) mod memberships;
mod suggest;

pub(crate) use identities::insert_identity_in;
pub use identities::{Identities, IdentityRecord};
pub use memberships::Memberships;
pub(crate) use memberships::{add_membership, create_personal_in, with_personal_account};
pub use suggest::{suggest_code, suggest_password};

use crate::error::StoreError;
use fastllm_core::access::AccountKind;
use fastllm_core::quota::{Period, Quota};

/// What a member may do. Platform members are owners, operators or
/// viewers; customer members are owners, admins, members or viewers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MemberRole {
    /// Everything, including other members.
    Owner,
    /// Platform: accounts, API keys, billing and prices; not upstreams,
    /// groups or members.
    Operator,
    /// Customer: the account's members and API keys.
    Admin,
    /// Customer: their own API keys.
    Member,
    /// Read only.
    Viewer,
}

impl MemberRole {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Owner => "owner",
            Self::Operator => "operator",
            Self::Admin => "admin",
            Self::Member => "member",
            Self::Viewer => "viewer",
        }
    }

    #[must_use]
    pub fn from_name(s: &str) -> Option<Self> {
        match s {
            "owner" => Some(Self::Owner),
            "operator" => Some(Self::Operator),
            "admin" => Some(Self::Admin),
            "member" => Some(Self::Member),
            "viewer" => Some(Self::Viewer),
            _ => None,
        }
    }

    /// Whether the role exists on the platform account (`platform`) or on
    /// a customer account.
    #[must_use]
    pub fn fits(self, platform: bool) -> bool {
        match self {
            Self::Owner | Self::Viewer => true,
            Self::Operator => platform,
            Self::Admin | Self::Member => !platform,
        }
    }
}

/// A membership: an identity in one account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemberRecord {
    pub id: i64,
    pub identity_id: i64,
    pub account_id: i64,
    /// Whether the account is the platform's.
    pub platform: bool,
    /// The account's name and kind, for listing an identity's accounts.
    pub account_name: String,
    pub kind: AccountKind,
    /// The identity's, for listing an account's members.
    pub username: String,
    pub display_name: Option<String>,
    pub role: MemberRole,
    /// The membership's own state; the identity's is separate.
    pub enabled: bool,
    pub created_at: i64,
    pub last_login_at: Option<i64>,
    /// Caps on what the member's API keys spend together, and what they
    /// spent. Unused on the platform account.
    pub quota: Quota,
}

/// Who owns a new account: an existing login, or one made with it.
#[derive(Debug, Clone, Copy)]
pub enum NewOwner<'a> {
    /// An identity, by id.
    Existing(i64),
    /// A new identity, with its password already hashed.
    New {
        username: &'a str,
        display_name: Option<&'a str>,
        password_hash: &'a str,
    },
}

/// Identity and membership storage, on the [`Store`](crate::Store) database.
#[derive(Debug, Clone)]
pub struct Members {
    identities: Identities,
    memberships: Memberships,
}

impl Members {
    pub(crate) fn new(identities: Identities, memberships: Memberships) -> Self {
        Self {
            identities,
            memberships,
        }
    }

    /// The own account of platform admin `identity`, which their API keys
    /// are billed to by default.
    ///
    /// # Errors
    /// Fails when they have none (they are not a platform admin).
    pub async fn admin_account(&self, identity: i64) -> Result<i64, StoreError> {
        self.memberships.admin_account(identity).await
    }

    /// The platform account's id.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn platform_account(&self) -> Result<i64, StoreError> {
        self.memberships.platform_account().await
    }

    /// Adds identity `identity` to `account` with `role`.
    ///
    /// # Errors
    /// Fails when either does not exist, the identity is already a member,
    /// the role does not fit the account, or the identity would span the
    /// platform and a customer account, or a personal account would get a
    /// second member.
    pub async fn add(
        &self,
        identity: i64,
        account: i64,
        role: MemberRole,
    ) -> Result<i64, StoreError> {
        self.memberships.add(identity, account, role).await
    }

    /// Creates an identity and adds it to `account`, in one step: a taken
    /// username or a refused membership leaves nothing behind.
    ///
    /// # Errors
    /// As [`Members::create_identity`] and [`Members::add`].
    pub async fn create(
        &self,
        account: i64,
        username: &str,
        display_name: Option<&str>,
        password_hash: &str,
        role: MemberRole,
    ) -> Result<i64, StoreError> {
        self.memberships
            .create(account, username, display_name, password_hash, role)
            .await
    }

    /// Creates the platform's first member, an owner, in one step with
    /// checking there is none yet: two first visitors cannot both become
    /// owner.
    ///
    /// # Errors
    /// [`StoreError::AlreadySetUp`] once the platform has a member; else
    /// as [`Members::create`].
    pub async fn create_first(
        &self,
        platform: i64,
        username: &str,
        display_name: Option<&str>,
        password_hash: &str,
    ) -> Result<i64, StoreError> {
        self.memberships
            .create_first(platform, username, display_name, password_hash)
            .await
    }

    /// Signs up: a new identity and a personal account of the same name
    /// that it owns, in one step.
    ///
    /// # Errors
    /// Fails on an invalid or taken username or account name.
    pub async fn sign_up(
        &self,
        username: &str,
        display_name: Option<&str>,
        password_hash: &str,
    ) -> Result<MemberRecord, StoreError> {
        self.memberships
            .sign_up(username, display_name, password_hash)
            .await
    }

    /// A new account of `kind` named `name` and its owner, in one step:
    /// every account can be signed in to from the start, and a taken
    /// username or a refused owner leaves no account behind.
    ///
    /// # Errors
    /// Fails on a taken account name or username, an unknown identity, or
    /// a platform identity as owner.
    pub async fn create_account_with_owner(
        &self,
        name: &str,
        role: crate::Role,
        kind: AccountKind,
        owner: NewOwner<'_>,
    ) -> Result<MemberRecord, StoreError> {
        self.memberships
            .create_account_with_owner(name, role, kind, owner)
            .await
    }

    /// A new account of `kind` named `name`, owned by `identity`.
    ///
    /// # Errors
    /// Fails on a taken name, or a platform identity.
    pub async fn create_owned_account(
        &self,
        identity: i64,
        name: &str,
        kind: AccountKind,
    ) -> Result<MemberRecord, StoreError> {
        self.memberships
            .create_owned_account(identity, name, kind)
            .await
    }

    /// Memberships of `account`, or of every account with `None`, by
    /// username.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn list(&self, account: Option<i64>) -> Result<Vec<MemberRecord>, StoreError> {
        self.memberships.list(account).await
    }

    /// Identity `identity`'s memberships, the platform's first, then by
    /// account name.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn of_identity(&self, identity: i64) -> Result<Vec<MemberRecord>, StoreError> {
        self.memberships.of_identity(identity).await
    }

    /// Account id -> its number of members, for the accounts `identity`
    /// is in.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn member_counts(
        &self,
        identity: i64,
    ) -> Result<std::collections::HashMap<i64, u32>, StoreError> {
        self.memberships.member_counts(identity).await
    }

    /// Identity `identity`'s membership of `account`, if any.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn membership(
        &self,
        identity: i64,
        account: i64,
    ) -> Result<Option<MemberRecord>, StoreError> {
        self.memberships.membership(identity, account).await
    }

    /// The membership with `id`.
    ///
    /// # Errors
    /// Fails when it does not exist.
    pub async fn get(&self, id: i64) -> Result<MemberRecord, StoreError> {
        self.memberships.get(id).await
    }

    /// Changes a membership's role or enabled state.
    ///
    /// # Errors
    /// Fails when it does not exist, the role does not fit the account, or
    /// the change would leave the account without an enabled owner.
    pub async fn update(
        &self,
        id: i64,
        role: Option<MemberRole>,
        enabled: Option<bool>,
    ) -> Result<(), StoreError> {
        self.memberships.update(id, role, enabled).await
    }

    /// Sets a customer membership's quotas. `None` leaves one unchanged;
    /// `Some(None)` removes it. A changed period starts a fresh count.
    ///
    /// # Errors
    /// Fails when the membership does not exist or a quota is negative.
    pub async fn set_quota(
        &self,
        id: i64,
        total: Option<Option<i64>>,
        period: Option<Option<(Period, i64)>>,
    ) -> Result<(), StoreError> {
        self.memberships.set_quota(id, total, period).await
    }

    /// Ends a membership, disabling the API keys it created there. The
    /// identity stays, with its other accounts. A platform admin's own
    /// account goes with them unless something depends on it (an API
    /// key, money in or out): else nobody could sign in to it.
    ///
    /// # Errors
    /// Fails when it does not exist, or is its account's last enabled
    /// owner.
    pub async fn delete(&self, id: i64) -> Result<(), StoreError> {
        self.memberships.delete(id).await
    }

    /// Whether the platform has any member yet (before the first, the
    /// admin token is the only way in).
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn platform_has_members(&self) -> Result<bool, StoreError> {
        self.memberships.platform_has_members().await
    }
}

pub(crate) fn validate_addition(
    platform: bool,
    kind: &str,
    members: i64,
    limit: Option<i64>,
    others: &[bool],
    role: MemberRole,
) -> Result<(), StoreError> {
    if !role.fits(platform) {
        return Err(StoreError::Invalid(format!(
            "role `{}` is not available on {} accounts",
            role.as_str(),
            if platform { "the platform" } else { "customer" }
        )));
    }
    // The platform's operators are not customers, and customers are not
    // operators: one login never reaches both sides.
    if others.iter().any(|p| *p != platform) {
        return Err(StoreError::Invalid(
            if platform {
                "a customer's login cannot be a platform member; create a separate one"
            } else {
                "a platform member's login cannot join a customer account"
            }
            .into(),
        ));
    }
    if !platform
        && AccountKind::from_name(kind) == Some(AccountKind::Personal)
        && (members > 0 || role != MemberRole::Owner)
    {
        return Err(StoreError::Invalid(
            "a personal account has only its owner; make it a team to add others".into(),
        ));
    }
    if let Some(limit) = limit.filter(|l| members >= *l) {
        return Err(StoreError::Invalid(format!(
            "this account is full: it may have at most {limit} members"
        )));
    }
    Ok(())
}

fn validate_quota(
    total: Option<Option<i64>>,
    period: Option<Option<(Period, i64)>>,
) -> Result<(), StoreError> {
    if total.flatten().is_some_and(|q| q < 0) || period.flatten().is_some_and(|(_, q)| q < 0) {
        return Err(StoreError::Invalid("a quota cannot be negative".into()));
    }
    Ok(())
}

pub(super) fn check_owner_counts(
    members: i64,
    owners: i64,
    platform: bool,
) -> Result<(), StoreError> {
    if members > 0 && owners == 0 {
        return Err(StoreError::Invalid(
            if platform {
                "the platform must keep at least one enabled owner"
            } else {
                "the account must keep at least one enabled owner"
            }
            .into(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::{NewInvite, SecretKey, Store};

    async fn store() -> Store {
        Store::in_memory(SecretKey::generate().unwrap().0)
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn the_platform_keeps_an_owner() {
        let s = store().await;
        let m = s.members();
        let p = m.platform_account().await.unwrap();
        assert!(!m.platform_has_members().await.unwrap());
        let alice = m
            .create(p, "alice", None, "h", MemberRole::Owner)
            .await
            .unwrap();
        let bob = m
            .create(p, "Bob", Some(" Bob B "), "h", MemberRole::Operator)
            .await
            .unwrap();
        assert!(m.platform_has_members().await.unwrap());

        // Alice is the only owner: she cannot be demoted, disabled or
        // removed until someone else is, nor her login disabled.
        let alice_id = m.get(alice).await.unwrap().identity_id;
        for r in [
            m.update(alice, Some(MemberRole::Viewer), None).await,
            m.update(alice, None, Some(false)).await,
            m.delete(alice).await,
            m.update_identity(alice_id, None, Some(false), None, None)
                .await
                .map(drop),
        ] {
            assert!(matches!(r, Err(StoreError::Invalid(_))), "{r:?}");
        }
        m.update(bob, Some(MemberRole::Owner), None).await.unwrap();
        m.delete(alice).await.unwrap();

        // Usernames are unique without regard to case.
        assert!(m.create_identity("bob", None, "h").await.is_err());
        let (rec, hash) = m.for_login("BOB").await.unwrap().unwrap();
        assert_eq!((rec.username.as_str(), hash.as_str()), ("Bob", "h"));
        assert_eq!(rec.display_name.as_deref(), Some("Bob B"));
    }

    #[tokio::test]
    async fn one_identity_many_accounts() {
        let s = store().await;
        let m = s.members();
        // Alice signs up: her own personal account.
        let mine = m.sign_up("alice", None, "h").await.unwrap();
        assert_eq!(
            (mine.kind, mine.role),
            (AccountKind::Personal, MemberRole::Owner)
        );
        let alice = mine.identity_id;
        // A personal account takes nobody else.
        let bob = m.create_identity("bob", None, "h").await.unwrap();
        assert!(
            m.add(bob, mine.account_id, MemberRole::Member)
                .await
                .is_err()
        );
        // Bob's team invites Alice; she joins it too.
        let acme = m
            .create_owned_account(bob, "acme", AccountKind::Team)
            .await
            .unwrap()
            .account_id;
        m.add(alice, acme, MemberRole::Admin).await.unwrap();
        assert!(
            m.add(alice, acme, MemberRole::Member).await.is_err(),
            "one membership per account"
        );
        let names: Vec<_> = m
            .of_identity(alice)
            .await
            .unwrap()
            .into_iter()
            .map(|r| (r.account_name, r.role))
            .collect();
        assert_eq!(
            names,
            [
                ("acme".to_owned(), MemberRole::Admin),
                ("alice".to_owned(), MemberRole::Owner)
            ]
        );
        // Leaving acme leaves her own account alone.
        let in_acme = m.membership(alice, acme).await.unwrap().unwrap();
        m.delete(in_acme.id).await.unwrap();
        assert_eq!(m.of_identity(alice).await.unwrap().len(), 1);
        // A personal account becomes a team's, and then takes others.
        s.billing().upgrade_to_team(mine.account_id).await.unwrap();
        m.add(bob, mine.account_id, MemberRole::Viewer)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn a_login_a_team_makes_has_a_personal_account_too() {
        let s = store().await;
        let m = s.members();
        let own = m.create_identity("own", None, "h").await.unwrap();
        let acme = m
            .create_owned_account(own, "acme", AccountKind::Team)
            .await
            .unwrap()
            .account_id;
        let kinds = |rows: Vec<MemberRecord>| -> Vec<(String, AccountKind, MemberRole)> {
            rows.into_iter()
                .map(|r| (r.account_name, r.kind, r.role))
                .collect()
        };
        // The team adds someone with a new login: they are in the team and
        // own a personal account of their own name.
        let dan = m
            .create(acme, "dan", None, "h", MemberRole::Member)
            .await
            .unwrap();
        let dan = m.get(dan).await.unwrap().identity_id;
        assert_eq!(
            kinds(m.of_identity(dan).await.unwrap()),
            [
                ("acme".to_owned(), AccountKind::Team, MemberRole::Member),
                ("dan".to_owned(), AccountKind::Personal, MemberRole::Owner),
            ]
        );
        // A taken name gets a suffix.
        s.billing()
            .create_user("eve", crate::Role::User)
            .await
            .unwrap();
        let eve = m
            .create(acme, "eve", None, "h", MemberRole::Member)
            .await
            .unwrap();
        let eve = m.get(eve).await.unwrap().identity_id;
        assert!(kinds(m.of_identity(eve).await.unwrap()).contains(&(
            "eve-personal".to_owned(),
            AccountKind::Personal,
            MemberRole::Owner
        )));
        // A team made with a new owner: the owner has a personal account.
        let lab = m
            .create_account_with_owner(
                "lab",
                crate::Role::User,
                AccountKind::Team,
                NewOwner::New {
                    username: "fay",
                    display_name: None,
                    password_hash: "h",
                },
            )
            .await
            .unwrap();
        assert_eq!(m.of_identity(lab.identity_id).await.unwrap().len(), 2);
        // A personal account made with a new owner is that personal account.
        let gus = m
            .create_account_with_owner(
                "gus",
                crate::Role::User,
                AccountKind::Personal,
                NewOwner::New {
                    username: "gus",
                    display_name: None,
                    password_hash: "h",
                },
            )
            .await
            .unwrap();
        assert_eq!(m.of_identity(gus.identity_id).await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn the_platform_and_customers_do_not_share_logins() {
        let s = store().await;
        let m = s.members();
        let p = m.platform_account().await.unwrap();
        let op = m
            .create(p, "op", None, "h", MemberRole::Owner)
            .await
            .unwrap();
        let op = m.get(op).await.unwrap().identity_id;
        // An admin is billed like anyone: they get an account of their
        // own, postpaid, that nobody signs in to.
        let own = m.admin_account(op).await.unwrap();
        let acct = s.billing().user(own).await.unwrap();
        assert_eq!(
            (acct.name.as_str(), acct.admin_id, acct.billing),
            ("op", Some(op), fastllm_core::ledger::BillingMode::Postpaid)
        );
        assert!(m.list(Some(own)).await.unwrap().is_empty());
        let carol = m.create_identity("carol", None, "h").await.unwrap();
        let acme = m
            .create_owned_account(carol, "acme", AccountKind::Team)
            .await
            .unwrap()
            .account_id;
        assert!(m.add(op, acme, MemberRole::Member).await.is_err());
        assert!(m.add(carol, p, MemberRole::Viewer).await.is_err());
        assert!(m.is_platform_identity(op).await.unwrap());
        assert!(!m.is_platform_identity(carol).await.unwrap());
    }

    #[tokio::test]
    async fn a_removed_admin_takes_their_unused_account_along() {
        let s = store().await;
        let m = s.members();
        let p = m.platform_account().await.unwrap();
        let customers = || async { s.billing().users().await.unwrap().len() };
        // Removed from the platform: their account goes with them.
        let id = m
            .create(p, "checker", None, "h", MemberRole::Owner)
            .await
            .unwrap();
        assert_eq!(customers().await, 1);
        m.delete(id).await.unwrap();
        assert_eq!(customers().await, 0, "the account went with them");
        // Their login deleted outright, over and over (as a script
        // cleaning up after itself would): no account piles up.
        for _ in 0..3 {
            let id = m
                .create(p, "checker3", None, "h", MemberRole::Owner)
                .await
                .unwrap();
            let identity = m.get(id).await.unwrap().identity_id;
            let own = m.admin_account(identity).await.unwrap();
            assert_eq!(s.billing().user(own).await.unwrap().name, "checker3");
            sqlx::query("DELETE FROM identities WHERE id = ?")
                .bind(identity)
                .execute(&s.pool)
                .await
                .unwrap();
            assert_eq!(customers().await, 0);
        }

        // One with API keys billed to it stays, for them.
        let id = m
            .create(p, "keeper", None, "h", MemberRole::Owner)
            .await
            .unwrap();
        let own = m
            .admin_account(m.get(id).await.unwrap().identity_id)
            .await
            .unwrap();
        let g = s.groups().create("g", None).await.unwrap();
        s.api_keys()
            .create_scoped("k", None, &crate::ApiKeyScope::Groups(vec![g]), own)
            .await
            .unwrap();
        m.delete(id).await.unwrap();
        assert!(s.billing().user(own).await.is_ok());
    }

    #[tokio::test]
    async fn a_member_limit_stops_new_members_only() {
        let s = store().await;
        let (m, inv) = (s.members(), s.invites());
        let owner = m.create_identity("own", None, "h").await.unwrap();
        let team = m
            .create_owned_account(owner, "lab", AccountKind::Team)
            .await
            .unwrap();
        s.billing()
            .update_account(
                team.account_id,
                &crate::AccountUpdate {
                    member_limit: Some(Some(2)),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        // Two seats: the owner and one more. Invitations do not hold seats.
        let new = || NewInvite {
            account: team.account_id,
            role: MemberRole::Member,
            invited_by: Some(team.id),
            quota: None,
            period_quota: None,
            ttl_secs: 3600,
        };
        let (a, b) = (
            inv.create(&new()).await.unwrap(),
            inv.create(&new()).await.unwrap(),
        );
        let ann = m.create_identity("ann", None, "h").await.unwrap();
        inv.accept(&a.code, ann).await.unwrap();
        let ben = m.create_identity("ben", None, "h").await.unwrap();
        let full = inv.accept(&b.code, ben).await.unwrap_err();
        assert!(full.to_string().contains("at most 2 members"), "{full}");
        // The refused invitation is still good for later.
        assert!(inv.peek(&b.code).await.is_ok());
        assert!(
            m.add(ben, team.account_id, MemberRole::Viewer)
                .await
                .is_err()
        );
        // Lowering the limit below the count removes nobody.
        s.billing()
            .update_account(
                team.account_id,
                &crate::AccountUpdate {
                    member_limit: Some(Some(1)),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(m.list(Some(team.account_id)).await.unwrap().len(), 2);
        // Lifted, the waiting invitation works.
        s.billing()
            .update_account(
                team.account_id,
                &crate::AccountUpdate {
                    member_limit: Some(None),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        inv.accept(&b.code, ben).await.unwrap();
        assert!(
            s.billing()
                .update_account(
                    team.account_id,
                    &crate::AccountUpdate {
                        member_limit: Some(Some(0)),
                        ..Default::default()
                    },
                )
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn roles_fit_their_account() {
        let s = store().await;
        let m = s.members();
        let p = m.platform_account().await.unwrap();
        let x = m.create_identity("x0", None, "h").await.unwrap();
        let acme = m
            .create_owned_account(x, "acme", AccountKind::Team)
            .await
            .unwrap();
        assert!(
            m.create(p, "x1", None, "h", MemberRole::Member)
                .await
                .is_err()
        );
        assert!(
            m.create(acme.account_id, "x2", None, "h", MemberRole::Operator)
                .await
                .is_err()
        );
        let x4 = m
            .create(acme.account_id, "x4", None, "h", MemberRole::Member)
            .await
            .unwrap();
        // A customer account keeps an owner too.
        assert!(m.delete(acme.id).await.is_err());
        m.set_quota(x4, Some(Some(5)), Some(Some((Period::Week, 2))))
            .await
            .unwrap();
        let q = m.get(x4).await.unwrap().quota;
        assert_eq!((q.total, q.period), (Some(5), Some((Period::Week, 2))));
        assert!(m.set_quota(x4, Some(Some(-1)), None).await.is_err());
        for bad in ["a", "has space", &"x".repeat(65)] {
            assert!(m.create_identity(bad, None, "h").await.is_err(), "{bad}");
        }
    }
}
