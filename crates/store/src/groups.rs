//! Upstream groups: named sets of upstreams that scope API keys.
//!
//! See SQLite migration 0006. Groups are addressed by id,
//! uid or name ([`GroupRef`]); membership and API key bindings reference ids.
//! Each member has its place in the group's failover order ([`Place`],
//! SQLite migration 0035): the order belongs to the group.
//! A model may have an order of its own in a group ([`ModelOrder`],
//! SQLite migration 0037), replacing the group's for it.
//! A group is public, open to every customer account, or private, only for
//! the accounts assigned it ([`Visibility`], SQLite migration 0043).

mod access;
mod routing;

pub(crate) use access::unbind_lost_in;
pub use routing::RoutingGroups;
pub(crate) use routing::{add_member, current_place, lock_groups};

use std::collections::HashMap;

pub use fastllm_core::schedule::Place;
use sqlx::SqlitePool;

use crate::error::StoreError;
use crate::upstreams::UpstreamRef;

/// How a caller names a group: by local id, global uid, or name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GroupRef {
    Id(i64),
    Uid(String),
    Name(String),
}

impl GroupRef {
    /// Reads a command-line argument: a number is an id, a UUID is a uid,
    /// anything else is a name. Group names can be neither, so this is
    /// never ambiguous.
    #[must_use]
    pub fn parse(s: &str) -> Self {
        let s = s.trim();
        if let Ok(id) = s.parse() {
            Self::Id(id)
        } else if let Ok(uid) = uuid::Uuid::parse_str(s) {
            Self::Uid(uid.hyphenated().to_string())
        } else {
            Self::Name(s.to_owned())
        }
    }
}

impl std::fmt::Display for GroupRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Id(id) => write!(f, "group {id}"),
            Self::Uid(uid) => write!(f, "group {uid}"),
            Self::Name(name) => write!(f, "group `{name}`"),
        }
    }
}

/// Who may use a group.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Visibility {
    /// Every customer account, without being assigned it.
    Public,
    /// Only the accounts assigned it (`account_groups`) and the teams of
    /// the organizations assigned it (`org_groups`).
    #[default]
    Private,
}

impl Visibility {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Public => "public",
            Self::Private => "private",
        }
    }

    #[must_use]
    pub fn from_name(s: &str) -> Option<Self> {
        match s {
            "public" => Some(Self::Public),
            "private" => Some(Self::Private),
            _ => None,
        }
    }
}

/// A group assigned to an account, and the ratio it charges that account.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Assignment {
    pub account: i64,
    /// Parts per million, in place of the group's; `None`: the group's.
    pub price_ratio: Option<i64>,
}

impl Assignment {
    /// At the group's own ratio.
    #[must_use]
    pub fn of(account: i64) -> Self {
        Self {
            account,
            price_ratio: None,
        }
    }
}

/// A group assigned to an organization: every team in it may use the
/// group, at `price_ratio` unless the team has its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OrgAssignment {
    pub org: i64,
    /// Parts per million, in place of the group's; `None`: the group's.
    pub price_ratio: Option<i64>,
}

/// How FastLLM handles an Anthropic safeguard requested in this group.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum ClaudeApproval {
    #[default]
    Off,
    Allow,
    Model {
        upstream: i64,
        model: String,
    },
}

impl ClaudeApproval {
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Allow => "allow",
            Self::Model { .. } => "model",
        }
    }
}

/// A group as listed, with its members and the API keys bound to it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupRecord {
    pub claude_approval: ClaudeApproval,
    pub id: i64,
    pub uid: String,
    /// Short public id, `grp_` and ten hex digits: what the console's
    /// links use. Set by the database on insert; never changes.
    pub sid: String,
    pub name: String,
    pub description: Option<String>,
    pub created_at: i64,
    /// Members, by upstream id ascending, each with its place in the
    /// group's order.
    pub upstreams: Vec<Member>,
    /// Ids of API keys bound to the group, ascending.
    pub api_keys: Vec<i64>,
    /// Price multiplier in parts per million (1 000 000 is 1x).
    pub price_ratio: i64,
    /// Models the group withholds (migration 0041), sorted.
    pub disabled_models: Vec<String>,
    /// Public or private (migration 0043).
    pub visibility: Visibility,
}

/// A model's own order in a group: every upstream that has a place for
/// it. Upstreams of the group serving the model without one go after all
/// of these.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelOrder {
    pub group: i64,
    pub model: String,
    /// By upstream id ascending.
    pub upstreams: Vec<Member>,
}

/// An upstream in a group, and where it sits in the group's order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Member {
    pub upstream: i64,
    pub place: Place,
}

/// Where an upstream joins a group unless told otherwise: the bottom of
/// the group's first level (priority 0, standard weight).
pub const DEFAULT_PLACE: Place = fastllm_core::routing::DEFAULT_PLACE;

/// What a group delete would orphan, when refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupInUse {
    pub api_keys: Vec<i64>,
}

/// Group storage, on the [`Store`](crate::Store) database.
#[derive(Debug, Clone)]
pub struct Groups {
    pool: SqlitePool,
    routing: RoutingGroups,
}

impl Groups {
    pub(crate) fn new(pool: SqlitePool, routing: RoutingGroups) -> Self {
        Self { pool, routing }
    }

    /// Creates a group and returns its id.
    ///
    /// # Errors
    /// Fails on an invalid or taken name, or a database error.
    pub async fn create(&self, name: &str, description: Option<&str>) -> Result<i64, StoreError> {
        self.routing.create(name, description).await
    }

    /// Every group with its members and bound API keys, by name.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn list(&self) -> Result<Vec<GroupRecord>, StoreError> {
        self.routing.list().await
    }

    /// Resolves `group` to its id.
    ///
    /// # Errors
    /// Fails when the group does not exist.
    pub async fn resolve(&self, group: &GroupRef) -> Result<i64, StoreError> {
        self.routing.resolve(group).await
    }

    /// Renames a group. References are by id, so nothing else changes.
    ///
    /// # Errors
    /// Fails when the group does not exist or the name is invalid or taken.
    pub async fn rename(&self, group: &GroupRef, name: &str) -> Result<(), StoreError> {
        self.routing.rename(group, name).await
    }

    /// Sets a group's description; blank clears it.
    ///
    /// # Errors
    /// Fails when the group does not exist.
    pub async fn describe(&self, group: &GroupRef, description: &str) -> Result<(), StoreError> {
        self.routing.describe(group, description).await
    }

    /// Adds `upstream` to `group` at `place`. Adding a member again moves
    /// it there.
    ///
    /// # Errors
    /// Fails when either does not exist.
    pub async fn add_upstream(
        &self,
        group: &GroupRef,
        upstream: &UpstreamRef,
        place: Place,
    ) -> Result<(), StoreError> {
        self.routing.add_upstream(group, upstream, place).await
    }

    /// Puts `upstream` in group `id` at `place` unless it is a member
    /// already; whether it joined now.
    ///
    /// # Errors
    /// Fails when either does not exist.
    pub async fn join(&self, id: i64, upstream: i64, place: Place) -> Result<bool, StoreError> {
        self.routing.join(id, upstream, place).await
    }

    /// Moves member `upstream` of `group` to `place`.
    ///
    /// # Errors
    /// Fails when either does not exist or the upstream is not a member.
    pub async fn set_place(
        &self,
        group: &GroupRef,
        upstream: &UpstreamRef,
        place: Place,
    ) -> Result<(), StoreError> {
        self.routing.set_place(group, upstream, place).await
    }

    /// Removes `upstream` from `group`.
    ///
    /// # Errors
    /// Fails when either does not exist or the upstream is not a member.
    pub async fn remove_upstream(
        &self,
        group: &GroupRef,
        upstream: &UpstreamRef,
    ) -> Result<(), StoreError> {
        self.routing.remove_upstream(group, upstream).await
    }

    /// Makes `group` public or private. Turning it private unbinds it from
    /// the API keys of accounts not assigned it, which lose its upstreams,
    /// and drops it from those accounts' default groups. Returns the API
    /// keys that lost it.
    ///
    /// # Errors
    /// Fails when the group does not exist.
    pub async fn set_visibility(
        &self,
        group: &GroupRef,
        visibility: Visibility,
    ) -> Result<Vec<i64>, StoreError> {
        self.routing.set_visibility(group, visibility).await
    }

    /// The customer accounts assigned `group`, by account id, each with
    /// the ratio the group charges it (`None`: the group's own). For a
    /// private group, the only ones that may use it.
    ///
    /// # Errors
    /// Fails when the group does not exist.
    pub async fn accounts(&self, group: &GroupRef) -> Result<Vec<Assignment>, StoreError> {
        self.routing.accounts(group).await
    }

    /// Every group's assigned accounts: group id -> its assignments, by
    /// account id.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn all_accounts(&self) -> Result<HashMap<i64, Vec<Assignment>>, StoreError> {
        self.routing.all_accounts().await
    }

    /// Assigns `group` to exactly `accounts`, personal or team, each at
    /// its own ratio or the group's. While the group is private, an
    /// account left out loses it: it is unbound from the account's API
    /// keys and its default groups. Returns the API keys that lost it.
    ///
    /// # Errors
    /// Fails when the group or an account does not exist, an account is
    /// the platform's, or a ratio is negative.
    pub async fn set_accounts(
        &self,
        group: &GroupRef,
        accounts: &[Assignment],
    ) -> Result<Vec<i64>, StoreError> {
        self.set_grants(group, Some(accounts), None).await
    }

    /// Every group's assigned organizations: group id -> its assignments,
    /// by organization id.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn all_orgs(&self) -> Result<HashMap<i64, Vec<OrgAssignment>>, StoreError> {
        self.routing.all_orgs().await
    }

    /// Assigns `group` to exactly `orgs`, each at its own ratio or the
    /// group's: every team in one may use it. While the group is private,
    /// a team that no longer may is unbound from it, as with
    /// [`set_accounts`](Self::set_accounts). Returns the API keys that
    /// lost it.
    ///
    /// # Errors
    /// Fails when the group or an organization does not exist, or a ratio
    /// is negative.
    pub async fn set_orgs(
        &self,
        group: &GroupRef,
        orgs: &[OrgAssignment],
    ) -> Result<Vec<i64>, StoreError> {
        self.set_grants(group, None, Some(orgs)).await
    }

    /// Replaces `group`'s assigned accounts, organizations, or both (each
    /// left as it is when `None`) in one step: while the group is private,
    /// only an account covered by neither afterwards is unbound from it,
    /// so a team moved from its own assignment to its organization's
    /// keeps the group. Returns the API keys that lost it.
    ///
    /// # Errors
    /// Fails when the group, an account or an organization does not
    /// exist, an account is the platform's, or a ratio is negative.
    pub async fn set_grants(
        &self,
        group: &GroupRef,
        accounts: Option<&[Assignment]>,
        orgs: Option<&[OrgAssignment]>,
    ) -> Result<Vec<i64>, StoreError> {
        self.routing.set_grants(group, accounts, orgs).await
    }

    /// Deletes a group. Its upstreams and API keys survive; membership and
    /// bindings go with it. Unless `force`, a group that API keys are bound
    /// to is kept and the API keys are returned: deleting it would take
    /// those upstreams away from them.
    ///
    /// # Errors
    /// Fails when the group does not exist.
    pub async fn delete(
        &self,
        group: &GroupRef,
        force: bool,
    ) -> Result<Option<GroupInUse>, StoreError> {
        self.routing.delete(group, force).await
    }

    /// Puts upstream `name` at `place` in every group it is in, for tests
    /// that only care about one order.
    ///
    /// # Errors
    /// Fails on a database error.
    #[doc(hidden)]
    pub async fn set_place_for_test(&self, name: &str, place: Place) -> Result<(), StoreError> {
        sqlx::query(
            "UPDATE group_members SET priority = ?, weight = ?
             WHERE upstream_id = (SELECT id FROM upstreams WHERE name = ?)",
        )
        .bind(place.priority)
        .bind(i64::from(place.weight))
        .bind(name)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// The groups each upstream belongs to, ascending by id, with its
    /// place in each: for the routing snapshot.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn memberships(&self) -> Result<HashMap<i64, Vec<(i64, Place)>>, StoreError> {
        // The gateway's reload task also holds the rest of its routing snapshot.
        Box::pin(self.routing.memberships()).await
    }

    /// Every model order set on its own, by group then model: each
    /// upstream's place for that model (see migration 0037). A model not
    /// here follows its group's order.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn model_orders(&self) -> Result<Vec<ModelOrder>, StoreError> {
        Box::pin(self.routing.model_orders()).await
    }

    /// Gives `model` its own order in `group`: exactly `upstreams`, each at
    /// its place, replacing any order it had. Each must be a member of
    /// the group serving the model. An empty list sets nothing: use
    /// [`clear_model_order`](Self::clear_model_order) to go back to the
    /// group's order.
    ///
    /// # Errors
    /// Fails when the group does not exist, the model is blank, or a
    /// upstream is not a member serving the model; nothing is written then.
    pub async fn set_model_order(
        &self,
        group: &GroupRef,
        model: &str,
        upstreams: &[(i64, Place)],
    ) -> Result<(), StoreError> {
        self.routing.set_model_order(group, model, upstreams).await
    }

    /// Every model a group withholds, as `(group, model)`, by group then
    /// model.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn disabled_models(&self) -> Result<Vec<(i64, String)>, StoreError> {
        Box::pin(self.routing.disabled_models()).await
    }

    /// Turns `model` off for `group` (`on` false) or back on. Returns
    /// whether that changed anything.
    ///
    /// # Errors
    /// Fails when the group does not exist or the model is blank.
    pub async fn set_model_enabled(
        &self,
        group: &GroupRef,
        model: &str,
        on: bool,
    ) -> Result<bool, StoreError> {
        self.routing.set_model_enabled(group, model, on).await
    }

    /// Sends `model` back to `group`'s order. Returns whether it had its
    /// own.
    ///
    /// # Errors
    /// Fails when the group does not exist.
    pub async fn clear_model_order(
        &self,
        group: &GroupRef,
        model: &str,
    ) -> Result<bool, StoreError> {
        self.routing.clear_model_order(group, model).await
    }
}

/// Trims and checks a group name: 1 to 64 characters, and not something
/// [`GroupRef::parse`] would read as an id or a uid.
fn validate_name(name: &str) -> Result<&str, StoreError> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 64 {
        return Err(StoreError::Invalid(
            "group name must be 1 to 64 characters".into(),
        ));
    }
    if !matches!(GroupRef::parse(name), GroupRef::Name(_)) {
        return Err(StoreError::Invalid(format!(
            "group name `{name}` looks like an id or uid; pick a name with letters"
        )));
    }
    Ok(name)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use fastllm_protocol::relay::Protocol;
    use fastllm_providers::Provider;

    use super::*;
    use crate::{ApiKeyScope, NewUpstream, SecretKey, Store};

    async fn store() -> Store {
        Store::in_memory(SecretKey::generate().unwrap().0)
            .await
            .unwrap()
    }

    fn upstream(name: &str) -> NewUpstream {
        NewUpstream {
            name: name.into(),
            protocol: Protocol::OpenAiChat,
            provider: Provider::Generic,
            base_url: "https://api.example.com".into(),
            proxy: None,
            enabled: true,
            settings: serde_json::Map::new(),
            remark: None,
            models: vec![("m".into(), None)],
            key: Some(format!("k-{name}")),
        }
    }

    fn name(s: &str) -> GroupRef {
        GroupRef::Name(s.into())
    }

    #[tokio::test]
    async fn create_rename_and_membership() {
        let s = store().await;
        let g = s.groups();
        let a = s.upsert(&upstream("a")).await.unwrap();
        let b = s.upsert(&upstream("b")).await.unwrap();
        let id = g.create(" team ", Some(" internal ")).await.unwrap();
        let lead = Place {
            priority: 5,
            weight: 2,
        };
        g.add_upstream(&name("team"), &UpstreamRef::Id(a), DEFAULT_PLACE)
            .await
            .unwrap();
        g.add_upstream(
            &GroupRef::Id(id),
            &UpstreamRef::Name("b".into()),
            DEFAULT_PLACE,
        )
        .await
        .unwrap();
        // Adding again moves it.
        g.add_upstream(&name("team"), &UpstreamRef::Id(a), lead)
            .await
            .unwrap();

        g.rename(&GroupRef::Id(id), "staff").await.unwrap();
        let list = g.list().await.unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].name, "staff");
        assert_eq!(list[0].description.as_deref(), Some("internal"));
        assert_eq!(
            list[0].upstreams,
            vec![
                Member {
                    upstream: a,
                    place: lead
                },
                Member {
                    upstream: b,
                    place: DEFAULT_PLACE
                }
            ]
        );
        g.set_place(&GroupRef::Id(id), &UpstreamRef::Id(b), lead)
            .await
            .unwrap();
        assert_eq!(g.list().await.unwrap()[0].upstreams[1].place, lead);
        assert_eq!(
            uuid::Uuid::parse_str(&list[0].uid)
                .unwrap()
                .get_version_num(),
            7
        );

        g.remove_upstream(&name("staff"), &UpstreamRef::Id(b))
            .await
            .unwrap();
        assert!(matches!(
            g.remove_upstream(&name("staff"), &UpstreamRef::Id(b)).await,
            Err(StoreError::NotFound(_))
        ));
        assert_eq!(g.memberships().await.unwrap()[&a], vec![(id, lead)]);

        // Deleting an upstream drops its memberships.
        s.delete(&UpstreamRef::Id(a)).await.unwrap();
        assert!(g.list().await.unwrap()[0].upstreams.is_empty());
    }

    #[tokio::test]
    async fn names_are_validated() {
        let s = store().await;
        let g = s.groups();
        g.create("team", None).await.unwrap();
        for bad in ["", "   ", "42", "0198a2c1-0000-7000-8000-000000000000"] {
            assert!(
                matches!(g.create(bad, None).await, Err(StoreError::Invalid(_))),
                "{bad:?}"
            );
        }
        assert!(matches!(
            g.create("team", None).await,
            Err(StoreError::Invalid(_))
        ));
        g.create("other", None).await.unwrap();
        assert!(matches!(
            g.rename(&name("other"), "team").await,
            Err(StoreError::Invalid(_))
        ));
        assert!(matches!(
            g.resolve(&name("nope")).await,
            Err(StoreError::NotFound(_))
        ));
    }

    #[tokio::test]
    async fn delete_refuses_groups_api_keys_depend_on() {
        let s = store().await;
        let g = s.groups();
        let a = s.upsert(&upstream("a")).await.unwrap();
        let gid = g.create("team", None).await.unwrap();
        g.add_upstream(&name("team"), &UpstreamRef::Id(a), DEFAULT_PLACE)
            .await
            .unwrap();
        let acct = s.api_keys().account_for_test("acme").await.unwrap();
        s.billing().set_account_groups(acct, &[gid]).await.unwrap();
        let t = s
            .api_keys()
            .create_scoped("t", None, &ApiKeyScope::Groups(vec![gid]), acct)
            .await
            .unwrap();

        let refused = g.delete(&name("team"), false).await.unwrap();
        assert_eq!(
            refused,
            Some(GroupInUse {
                api_keys: vec![t.record.id]
            })
        );
        assert_eq!(g.list().await.unwrap().len(), 1, "kept");

        assert_eq!(g.delete(&name("team"), true).await.unwrap(), None);
        assert!(g.list().await.unwrap().is_empty());
        // The upstream and the API key survive; the API key is now scoped to
        // nothing rather than to everything.
        assert_eq!(s.load().await.unwrap().len(), 1);
        let rec = &s.api_keys().list().await.unwrap()[0];
        assert_eq!(rec.scope, ApiKeyScope::Groups(vec![]));

        // An empty group deletes without force.
        g.create("empty", None).await.unwrap();
        assert_eq!(g.delete(&name("empty"), false).await.unwrap(), None);
    }

    #[tokio::test]
    async fn public_groups_are_open_to_all_private_ones_to_their_accounts() {
        let s = store().await;
        let g = s.groups();
        let keys = s.api_keys();
        let b = s.billing();
        let gid = g.create("vip", None).await.unwrap();
        let (acme, lab) = (
            keys.account_for_test("acme").await.unwrap(),
            keys.account_for_test("lab").await.unwrap(),
        );
        let scope = ApiKeyScope::Groups(vec![gid]);
        assert_eq!(g.list().await.unwrap()[0].visibility, Visibility::Private);

        // Private: only an account assigned it.
        assert!(matches!(
            keys.create_scoped("x", None, &scope, acme).await,
            Err(StoreError::Invalid(_))
        ));
        g.set_accounts(&name("vip"), &[Assignment::of(lab)])
            .await
            .unwrap();
        assert_eq!(
            g.accounts(&name("vip")).await.unwrap(),
            [Assignment::of(lab)]
        );
        let on_lab = keys.create_scoped("l", None, &scope, lab).await.unwrap();

        // Public: every account, without being assigned it.
        g.set_visibility(&name("vip"), Visibility::Public)
            .await
            .unwrap();
        assert_eq!(b.usable_groups(acme).await.unwrap(), [gid]);
        let on_acme = keys.create_scoped("a", None, &scope, acme).await.unwrap();
        // Taking an account's groups leaves a public one bound.
        assert!(b.set_account_groups(acme, &[]).await.unwrap().is_empty());

        // Private again: acme's API key loses it, lab's keeps it.
        let unbound = g
            .set_visibility(&name("vip"), Visibility::Private)
            .await
            .unwrap();
        assert_eq!(unbound, [on_acme.record.id]);
        let scope_of = |id: i64| {
            let keys = keys.clone();
            async move {
                keys.list()
                    .await
                    .unwrap()
                    .into_iter()
                    .find(|k| k.id == id)
                    .unwrap()
                    .scope
            }
        };
        assert_eq!(
            scope_of(on_acme.record.id).await,
            ApiKeyScope::Groups(vec![])
        );
        assert_eq!(scope_of(on_lab.record.id).await, scope);

        // Taking lab off the group's accounts unbinds it there too.
        assert_eq!(
            g.set_accounts(&name("vip"), &[]).await.unwrap(),
            [on_lab.record.id]
        );
        assert!(matches!(
            g.set_accounts(&name("vip"), &[Assignment::of(999)]).await,
            Err(StoreError::NotFound(_))
        ));
    }

    #[tokio::test]
    async fn an_organizations_groups_are_open_to_its_teams() {
        let s = store().await;
        let g = s.groups();
        let keys = s.api_keys();
        let b = s.billing();
        let gid = g.create("vip", None).await.unwrap();
        let team = keys.account_for_test("acme").await.unwrap();
        sqlx::query("UPDATE users SET kind = 'team' WHERE id = ?")
            .bind(team)
            .execute(&s.pool)
            .await
            .unwrap();
        let org = {
            let mut conn = s.pool.acquire().await.unwrap();
            crate::orgs::insert_organization(&mut conn, "Acme", None)
                .await
                .unwrap()
        };
        s.orgs().set_team_org(team, Some(org)).await.unwrap();
        let scope = ApiKeyScope::Groups(vec![gid]);
        assert!(matches!(
            keys.create_scoped("x", None, &scope, team).await,
            Err(StoreError::Invalid(_))
        ));

        // Assigned to the organization: its team may use it, at the
        // organization's ratio unless the team has its own.
        g.set_orgs(
            &name("vip"),
            &[OrgAssignment {
                org,
                price_ratio: Some(1_500_000),
            }],
        )
        .await
        .unwrap();
        assert_eq!(b.usable_groups(team).await.unwrap(), [gid]);
        assert_eq!(b.group_ratios_for(team).await.unwrap()[&gid], 1_500_000);
        let key = keys.create_scoped("k", None, &scope, team).await.unwrap();
        g.set_accounts(
            &name("vip"),
            &[Assignment {
                account: team,
                price_ratio: Some(800_000),
            }],
        )
        .await
        .unwrap();
        assert_eq!(b.group_ratios_for(team).await.unwrap()[&gid], 800_000);
        g.set_accounts(&name("vip"), &[]).await.unwrap();
        assert_eq!(b.group_ratios_for(team).await.unwrap()[&gid], 1_500_000);

        // Leaving the organization takes the group from its API keys.
        s.orgs().set_team_org(team, None).await.unwrap();
        assert!(b.usable_groups(team).await.unwrap().is_empty());
        let scope_now = keys
            .list()
            .await
            .unwrap()
            .into_iter()
            .find(|k| k.id == key.record.id)
            .unwrap()
            .scope;
        assert_eq!(scope_now, ApiKeyScope::Groups(vec![]));

        // Taking the group from the organization unbinds its teams too.
        s.orgs().set_team_org(team, Some(org)).await.unwrap();
        let again = keys.create_scoped("k2", None, &scope, team).await.unwrap();
        assert_eq!(
            g.set_orgs(&name("vip"), &[]).await.unwrap(),
            [again.record.id]
        );
    }

    #[test]
    fn refs_parse() {
        assert_eq!(GroupRef::parse("3"), GroupRef::Id(3));
        assert_eq!(GroupRef::parse("team"), GroupRef::Name("team".into()));
    }
}
