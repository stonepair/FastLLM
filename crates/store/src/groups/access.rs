//! Account and organization grants for routing groups.

use std::collections::{BTreeMap, HashMap};

use sqlx::{Connection, Database, Encode, QueryBuilder, Type};

use super::routing::resolve_group;
use super::{Assignment, GroupInUse, GroupRef, OrgAssignment, RoutingGroups, Visibility};
use crate::error::StoreError;
use crate::repository::{with_db, write_tx};
use crate::settings::DEFAULT_API_KEY_GROUPS;

#[derive(Clone, Copy)]
enum Grantee {
    Account,
    Org,
}

impl Grantee {
    fn grants(self) -> &'static str {
        match self {
            Self::Account => "account_groups",
            Self::Org => "org_groups",
        }
    }

    fn column(self) -> &'static str {
        match self {
            Self::Account => "account_id",
            Self::Org => "org_id",
        }
    }
}

macro_rules! lock_grant_accounts {
    ($db:ty, $tx:ident, $dialect:ident, $grants:expr) => {{
        if let Some(grants) = $grants {
            for &id in grants.keys() {
                let mut query =
                    QueryBuilder::<$db>::new("SELECT id FROM users WHERE NOT platform AND id = ");
                query.push_bind(id).push($dialect.for_update());
                if query
                    .build_query_scalar::<i64>()
                    .fetch_optional(&mut *$tx)
                    .await?
                    .is_none()
                {
                    return Err(StoreError::NotFound(format!("account {id}")));
                }
            }
        }
    }};
}

// Team moves use the same organization locks, before locking accounts.
macro_rules! lock_grant_orgs {
    ($db:ty, $tx:ident, $dialect:ident, $group:ident, $incoming:expr) => {{
        let mut query = QueryBuilder::<$db>::new("SELECT org_id FROM org_groups WHERE group_id = ");
        query.push_bind($group);
        let mut ids: Vec<i64> = query.build_query_scalar().fetch_all(&mut *$tx).await?;
        let incoming: Vec<i64> = $incoming.collect();
        ids.extend_from_slice(&incoming);
        ids.sort_unstable();
        ids.dedup();
        for org in ids {
            if crate::orgs::lock_org!($db, $tx, $dialect, org).is_none() && incoming.contains(&org)
            {
                return Err(StoreError::NotFound(format!("organization {org}")));
            }
        }
    }};
}

macro_rules! replace_grants {
    ($db:ty, $tx:ident, $group:ident, $kind:expr, $grants:expr) => {{
        if let Some(grants) = $grants {
            let kind = $kind;
            let mut delete = QueryBuilder::<$db>::new("DELETE FROM ");
            delete
                .push(kind.grants())
                .push(" WHERE group_id = ")
                .push_bind($group);
            delete.build().execute(&mut *$tx).await?;
            for (id, price_ratio) in grants {
                let mut insert = QueryBuilder::<$db>::new("INSERT INTO ");
                insert
                    .push(kind.grants())
                    .push(" (")
                    .push(kind.column())
                    .push(", group_id, price_ratio) ");
                insert.push_values(
                    std::iter::once((id, price_ratio)),
                    |mut row, (id, price_ratio)| {
                        row.push_bind(id).push_bind($group).push_bind(price_ratio);
                    },
                );
                insert.build().execute(&mut *$tx).await?;
            }
        }
    }};
}

fn push_unassigned<Db: Database>(query: &mut QueryBuilder<Db>, group: i64)
where
    for<'q> i64: Encode<'q, Db> + Type<Db>,
{
    query
        .push("NOT u.platform AND u.admin_id IS NULL
               AND NOT EXISTS (SELECT 1 FROM account_groups a WHERE a.account_id = u.id AND a.group_id = ")
        .push_bind(group)
        .push(") AND NOT EXISTS (SELECT 1 FROM org_groups o WHERE o.org_id = u.org_id AND o.group_id = ")
        .push_bind(group)
        .push(")");
}

macro_rules! unbind_unassigned {
    ($db:ty, $tx:ident, $dialect:ident, $group:ident) => {{
        let mut bindings =
            QueryBuilder::<$db>::new("SELECT api_key_id FROM api_key_groups WHERE group_id = ");
        bindings.push_bind($group).push(
            " AND EXISTS (SELECT 1 FROM api_keys k JOIN users u ON u.id = k.user_id
                          WHERE k.id = api_key_groups.api_key_id AND ",
        );
        push_unassigned(&mut bindings, $group);
        bindings
            .push(") ORDER BY api_key_id")
            .push($dialect.for_update());
        let keys: Vec<i64> = bindings.build_query_scalar().fetch_all(&mut *$tx).await?;
        if !keys.is_empty() {
            let mut delete =
                QueryBuilder::<$db>::new("DELETE FROM api_key_groups WHERE group_id = ");
            delete.push_bind($group).push(" AND api_key_id IN (");
            $dialect.push_json_list(&mut delete, serde_json::json!(keys).to_string(), true);
            delete.push(")").build().execute(&mut *$tx).await?;
        }

        let mut settings =
            QueryBuilder::<$db>::new("SELECT account_id FROM account_settings WHERE ");
        settings
            .push($dialect.setting_key())
            .push(" = ")
            .push_bind(DEFAULT_API_KEY_GROUPS)
            .push(
                " AND EXISTS (SELECT 1 FROM users u WHERE u.id = account_settings.account_id AND ",
            );
        push_unassigned(&mut settings, $group);
        settings.push(") ORDER BY account_id");
        let accounts: Vec<i64> = settings.build_query_scalar().fetch_all(&mut *$tx).await?;
        for account in accounts {
            crate::settings::prune_default_groups_on!($db, &mut *$tx, $dialect, account);
        }
        keys
    }};
}

// The caller holds the account row while changing its organization or grants.
macro_rules! unbind_lost_in {
    ($db:ty, $tx:ident, $dialect:ident, $account:ident) => {{
        use sqlx::QueryBuilder;
        let restrict = |sql: &'static str| {
            let mut query = QueryBuilder::<$db>::new(sql);
            query.push(" WHERE api_key_id IN (
                SELECT k.id FROM api_keys k JOIN users u ON u.id = k.user_id
                WHERE NOT u.platform AND u.admin_id IS NULL AND u.id = ")
                .push_bind($account)
                .push(") AND group_id IN (SELECT id FROM ")
                .push($dialect.groups_table())
                .push(" WHERE visibility = 'private')
                    AND NOT EXISTS (SELECT 1 FROM account_groups a
                        WHERE a.group_id = api_key_groups.group_id AND a.account_id = ")
                .push_bind($account)
                .push(") AND NOT EXISTS (SELECT 1 FROM org_groups o JOIN users u ON u.org_id = o.org_id
                        WHERE o.group_id = api_key_groups.group_id AND u.id = ")
                .push_bind($account)
                .push(")");
            query
        };
        let mut select = restrict("SELECT DISTINCT api_key_id FROM api_key_groups");
        let keys: Vec<i64> = select.push(" ORDER BY api_key_id")
            .build_query_scalar().fetch_all(&mut *$tx).await?;
        if !keys.is_empty() {
            restrict("DELETE FROM api_key_groups").build().execute(&mut *$tx).await?;
        }
        $crate::settings::prune_default_groups_on!($db, &mut *$tx, $dialect, $account);
        keys
    }};
}
pub(crate) use unbind_lost_in;

impl RoutingGroups {
    /// Returns a group's direct account grants in account ID order.
    ///
    /// # Errors
    /// Fails if the group is missing or the grants cannot be read.
    pub async fn accounts(&self, group: &GroupRef) -> Result<Vec<Assignment>, StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = crate::repository::read_tx!(conn, dialect);
            let id = resolve_group!(Db, &mut *tx, dialect, group, false);
            let mut query = QueryBuilder::<Db>::new(
                "SELECT account_id, price_ratio FROM account_groups WHERE group_id = ",
            );
            query.push_bind(id).push(" ORDER BY account_id");
            let rows: Vec<(i64, Option<i64>)> = query.build_query_as().fetch_all(&mut *tx).await?;
            tx.commit().await?;
            Ok(rows
                .into_iter()
                .map(|(account, price_ratio)| Assignment {
                    account,
                    price_ratio,
                })
                .collect())
        })
    }

    /// Returns each group's direct account grants in account ID order.
    ///
    /// # Errors
    /// Fails if the grants cannot be read.
    pub async fn all_accounts(&self) -> Result<HashMap<i64, Vec<Assignment>>, StoreError> {
        with_db!(&self.pool, |Db, conn, _dialect| {
            let rows: Vec<(i64, i64, Option<i64>)> = sqlx::query_as::<Db, _>(
                "SELECT group_id, account_id, price_ratio FROM account_groups ORDER BY account_id",
            )
            .fetch_all(&mut *conn)
            .await?;
            let mut out: HashMap<i64, Vec<Assignment>> = HashMap::new();
            for (group, account, price_ratio) in rows {
                out.entry(group).or_default().push(Assignment {
                    account,
                    price_ratio,
                });
            }
            Ok(out)
        })
    }

    /// Returns each group's organization grants in organization ID order.
    ///
    /// # Errors
    /// Fails if the grants cannot be read.
    pub async fn all_orgs(&self) -> Result<HashMap<i64, Vec<OrgAssignment>>, StoreError> {
        with_db!(&self.pool, |Db, conn, _dialect| {
            let rows: Vec<(i64, i64, Option<i64>)> = sqlx::query_as::<Db, _>(
                "SELECT group_id, org_id, price_ratio FROM org_groups ORDER BY org_id",
            )
            .fetch_all(&mut *conn)
            .await?;
            let mut out: HashMap<i64, Vec<OrgAssignment>> = HashMap::new();
            for (group, org, price_ratio) in rows {
                out.entry(group)
                    .or_default()
                    .push(OrgAssignment { org, price_ratio });
            }
            Ok(out)
        })
    }

    /// Replaces the specified kinds of grants. A private group's API key and
    /// default group bindings are pruned in the same transaction.
    ///
    /// # Errors
    /// Fails if the group or a grantee is missing, an account is the platform
    /// account, a ratio is negative, or the changes cannot be committed.
    pub async fn set_grants(
        &self,
        group: &GroupRef,
        accounts: Option<&[Assignment]>,
        orgs: Option<&[OrgAssignment]>,
    ) -> Result<Vec<i64>, StoreError> {
        let account_grants = accounts.map(|rows| rows.iter().map(|a| (a.account, a.price_ratio)));
        let org_grants = orgs.map(|rows| rows.iter().map(|a| (a.org, a.price_ratio)));
        if account_grants
            .clone()
            .into_iter()
            .flatten()
            .chain(org_grants.clone().into_iter().flatten())
            .any(|(_, ratio)| ratio.is_some_and(|value| value < 0))
        {
            return Err(StoreError::Invalid("price ratio cannot be negative".into()));
        }
        // Match the existing API when a grantee appears twice: the last ratio wins.
        let accounts = account_grants.map(|rows| rows.collect::<BTreeMap<_, _>>());
        let orgs = org_grants.map(|rows| rows.collect::<BTreeMap<_, _>>());
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            let id = resolve_group!(Db, &mut *tx, dialect, group, true);
            lock_grant_orgs!(
                Db,
                tx,
                dialect,
                id,
                orgs.iter().flat_map(|orgs| orgs.keys().copied())
            );
            lock_grant_accounts!(Db, tx, dialect, &accounts);
            replace_grants!(Db, tx, id, Grantee::Account, &accounts);
            replace_grants!(Db, tx, id, Grantee::Org, &orgs);
            let mut query = QueryBuilder::<Db>::new("SELECT visibility FROM ");
            query
                .push(dialect.groups_table())
                .push(" WHERE id = ")
                .push_bind(id);
            let visibility: String = query.build_query_scalar().fetch_one(&mut *tx).await?;
            let unbound = if visibility == Visibility::Public.as_str() {
                Vec::new()
            } else {
                unbind_unassigned!(Db, tx, dialect, id)
            };
            tx.commit().await?;
            Ok(unbound)
        })
    }

    /// Deletes a group and its bindings while preserving upstreams and API
    /// keys. Without force, returns the bound keys and leaves the group intact.
    ///
    /// # Errors
    /// Fails if the group is missing or the changes cannot be committed.
    pub async fn delete(
        &self,
        group: &GroupRef,
        force: bool,
    ) -> Result<Option<GroupInUse>, StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            let id = resolve_group!(Db, &mut *tx, dialect, group, true);
            if !force {
                let mut query = QueryBuilder::<Db>::new(
                    "SELECT api_key_id FROM api_key_groups WHERE group_id = ",
                );
                query.push_bind(id).push(" ORDER BY api_key_id");
                let api_keys = query.build_query_scalar().fetch_all(&mut *tx).await?;
                if !api_keys.is_empty() {
                    tx.commit().await?;
                    return Ok(Some(GroupInUse { api_keys }));
                }
            }

            lock_grant_orgs!(Db, tx, dialect, id, std::iter::empty::<i64>());

            // MySQL cascades skip the child triggers that advance the auth
            // version. Delete those rows explicitly before the parent.
            for sql in [
                "DELETE FROM api_key_groups WHERE group_id = ",
                "DELETE FROM account_groups WHERE group_id = ",
                "DELETE FROM org_groups WHERE group_id = ",
            ] {
                let mut delete = QueryBuilder::<Db>::new(sql);
                delete.push_bind(id).build().execute(&mut *tx).await?;
            }
            let mut delete = QueryBuilder::<Db>::new("DELETE FROM ");
            delete
                .push(dialect.groups_table())
                .push(" WHERE id = ")
                .push_bind(id);
            delete.build().execute(&mut *tx).await?;

            // Public groups may be defaulted without an explicit grant. Decode
            // stored values on every driver, including legacy malformed rows.
            let mut defaults =
                QueryBuilder::<Db>::new("SELECT account_id, value FROM account_settings WHERE ");
            defaults
                .push(dialect.setting_key())
                .push(" = ")
                .push_bind(DEFAULT_API_KEY_GROUPS)
                .push(" ORDER BY account_id");
            let rows: Vec<(i64, String)> = defaults.build_query_as().fetch_all(&mut *tx).await?;
            for (account, value) in rows {
                if serde_json::from_str::<Vec<i64>>(&value).is_ok_and(|ids| ids.contains(&id)) {
                    crate::settings::prune_default_groups_on!(Db, &mut *tx, dialect, account);
                }
            }
            tx.commit().await?;
            Ok(None)
        })
    }

    /// Sets a group's visibility and returns the keys that lost access.
    ///
    /// # Errors
    /// Fails if the group is missing or the changes cannot be committed.
    pub async fn set_visibility(
        &self,
        group: &GroupRef,
        visibility: Visibility,
    ) -> Result<Vec<i64>, StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            let id = resolve_group!(Db, &mut *tx, dialect, group, true);
            if visibility == Visibility::Private {
                lock_grant_orgs!(Db, tx, dialect, id, std::iter::empty::<i64>());
            }
            let mut update = QueryBuilder::<Db>::new("UPDATE ");
            update
                .push(dialect.groups_table())
                .push(" SET visibility = ")
                .push_bind(visibility.as_str())
                .push(" WHERE id = ")
                .push_bind(id);
            update.build().execute(&mut *tx).await?;
            let unbound = if visibility == Visibility::Private {
                unbind_unassigned!(Db, tx, dialect, id)
            } else {
                Vec::new()
            };
            tx.commit().await?;
            Ok(unbound)
        })
    }
}
