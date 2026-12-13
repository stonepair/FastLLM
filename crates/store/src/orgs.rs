//! Organizations: a level above team accounts.
//! An organization groups teams and has
//! admins, who make teams in it and manage its teams' members. Billing
//! stays on each team.

use sqlx::{Connection, Database, FromRow, QueryBuilder};

use crate::billing::{insert_account_in, valid_account_name};
use crate::error::StoreError;
use crate::groups::unbind_lost_in;
use crate::members::{
    MemberRole, NewOwner, add_membership, create_personal_in, insert_identity_in,
};
use crate::repository::{RepositoryPool, with_db, write_tx};
use crate::{BillingMode, Role};
use fastllm_core::access::AccountKind;

/// An organization, with how many teams and admins it has.
#[derive(Debug, Clone, PartialEq, Eq, FromRow)]
pub struct OrgRecord {
    pub id: i64,
    /// Short public id, `org_` and ten hex digits: what the console's
    /// links use. Set by the database on insert; never changes.
    pub sid: String,
    pub name: String,
    pub remark: Option<String>,
    pub created_at: i64,
    pub teams: i64,
    pub admins: i64,
    pub self_service: bool,
}

/// One of an organization's admins.
#[derive(Debug, Clone, PartialEq, Eq, FromRow)]
pub struct OrgAdminRecord {
    pub org_id: i64,
    pub identity_id: i64,
    pub username: String,
    pub display_name: Option<String>,
    pub created_at: i64,
    pub inherited: bool,
}

pub(crate) fn valid_name(name: &str) -> Result<&str, StoreError> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 64 {
        return Err(StoreError::Invalid(
            "organization name must be 1 to 64 characters".into(),
        ));
    }
    Ok(name)
}

/// Organization and team administration on a shared database.
#[derive(Debug, Clone)]
pub struct Orgs {
    pool: RepositoryPool,
}

fn org_query<Db: Database>() -> QueryBuilder<Db> {
    QueryBuilder::new(
        "SELECT o.id, o.sid, o.name, o.remark, o.created_at,
                o.founding_team_id IS NOT NULL AS self_service,
                (SELECT count(*) FROM users u WHERE u.org_id = o.id) AS teams,
                (SELECT count(*) FROM effective_org_admins a WHERE a.org_id = o.id) AS admins
         FROM organizations o",
    )
}

fn missing_org(id: i64) -> StoreError {
    StoreError::NotFound(format!("organization {id}"))
}

pub(crate) fn duplicate_org(error: sqlx::Error, name: &str) -> StoreError {
    match &error {
        sqlx::Error::Database(db) if db.is_unique_violation() => {
            StoreError::Invalid(format!("organization `{name}` already exists"))
        }
        _ => error.into(),
    }
}

macro_rules! read_org {
    ($db:ty, $conn:expr, $org:ident) => {{
        let mut query = org_query::<$db>();
        query.push(" WHERE o.id = ").push_bind($org);
        query
            .build_query_as::<OrgRecord>()
            .fetch_optional($conn)
            .await?
            .ok_or_else(|| missing_org($org))
    }};
}

macro_rules! lock_org {
    ($db:ty, $tx:ident, $dialect:ident, $org:expr) => {{
        let mut query = sqlx::QueryBuilder::<$db>::new("SELECT id FROM organizations WHERE id = ");
        query.push_bind($org).push($dialect.for_update());
        query
            .build_query_scalar::<i64>()
            .fetch_optional(&mut *$tx)
            .await?
    }};
}
pub(crate) use lock_org;

macro_rules! insert_org_in {
    ($db:ty, $conn:ident, $dialect:expr, $name:ident, $remark:ident) => {{
        let id: i64 =
            $crate::repository::allocate_collaboration_id!($db, $conn, $dialect, "organization");
        let mut insert = QueryBuilder::<$db>::new("INSERT INTO organizations (id, name, remark) ");
        insert.push_values(std::iter::once(()), |mut row, ()| {
            row.push_bind(id).push_bind($name).push_bind($remark);
        });
        insert
            .build()
            .execute(&mut *$conn)
            .await
            .map_err(|error| $crate::orgs::duplicate_org(error, $name))?;
        id
    }};
}

pub(crate) use insert_org_in;

#[cfg(test)]
pub(crate) async fn insert_organization(
    conn: &mut sqlx::SqliteConnection,
    name: &str,
    remark: Option<&str>,
) -> Result<i64, StoreError> {
    let name = valid_name(name)?;
    let remark = remark.map(str::trim).filter(|value| !value.is_empty());
    Ok(insert_org_in!(
        sqlx::Sqlite,
        conn,
        crate::query::Dialect::Sqlite,
        name,
        remark
    ))
}

macro_rules! add_admin_in {
    ($db:ty, $tx:ident, $dialect:ident, $org:ident, $admin:expr) => {{
        let identity = match $admin {
            NewOwner::Existing(identity) => identity,
            NewOwner::New {
                username,
                display_name,
                password_hash,
            } => {
                let identity = insert_identity_in!($db, $tx, username, display_name, password_hash);
                create_personal_in!($db, $tx, identity, username);
                identity
            }
        };
        let mut login = QueryBuilder::<$db>::new("SELECT id FROM identities WHERE id = ");
        login.push_bind(identity).push($dialect.for_update());
        login
            .build_query_scalar::<i64>()
            .fetch_optional(&mut *$tx)
            .await?
            .ok_or_else(|| StoreError::NotFound(format!("login {identity}")))?;
        let mut query = QueryBuilder::<$db>::new(
            "SELECT EXISTS (SELECT 1 FROM members m JOIN users u ON u.id = m.account_id
                            WHERE u.platform AND m.identity_id = ",
        );
        query.push_bind(identity).push(")");
        if query
            .build_query_scalar::<bool>()
            .fetch_one(&mut *$tx)
            .await?
        {
            return Err(StoreError::Invalid(
                "a platform member's login cannot run an organization".into(),
            ));
        }
        let mut add = QueryBuilder::<$db>::new("INSERT INTO org_admins (org_id, identity_id) ");
        add.push_values(std::iter::once(()), |mut row, ()| {
            row.push_bind($org).push_bind(identity);
        });
        add.build().execute(&mut *$tx).await.map_err(|e| match &e {
            sqlx::Error::Database(db) if db.is_unique_violation() => {
                StoreError::Invalid("already an admin of this organization".into())
            }
            _ => e.into(),
        })?;
        identity
    }};
}

macro_rules! set_org_in {
    ($db:ty, $tx:ident, $account:ident, $org:expr) => {{
        let mut query = QueryBuilder::<$db>::new("UPDATE users SET org_id = ");
        query
            .push_bind($org)
            .push(" WHERE id = ")
            .push_bind($account);
        query.build().execute(&mut *$tx).await?;
    }};
}

impl Orgs {
    pub(crate) fn new(pool: RepositoryPool) -> Self {
        Self { pool }
    }

    /// All organizations, ordered by name.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn list(&self) -> Result<Vec<OrgRecord>, StoreError> {
        with_db!(&self.pool, |Db, conn, _dialect| {
            let mut query = org_query::<Db>();
            query.push(" ORDER BY lower(o.name), o.id");
            Ok(query.build_query_as().fetch_all(&mut *conn).await?)
        })
    }

    /// Returns an organization by ID.
    ///
    /// # Errors
    /// Fails if the organization is missing or cannot be read.
    pub async fn get(&self, id: i64) -> Result<OrgRecord, StoreError> {
        with_db!(&self.pool, |Db, conn, _dialect| {
            read_org!(Db, &mut *conn, id)
        })
    }

    /// Organizations administered by the identity.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn run_by(&self, identity: i64) -> Result<Vec<OrgRecord>, StoreError> {
        with_db!(&self.pool, |Db, conn, _dialect| {
            let mut query = org_query::<Db>();
            query
                .push(" JOIN effective_org_admins a ON a.org_id = o.id AND a.identity_id = ")
                .push_bind(identity)
                .push(" ORDER BY lower(o.name), o.id");
            Ok(query.build_query_as().fetch_all(&mut *conn).await?)
        })
    }

    /// Whether an identity administers an organization.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn is_admin(&self, identity: i64, org: i64) -> Result<bool, StoreError> {
        with_db!(&self.pool, |Db, conn, _dialect| {
            let mut query = QueryBuilder::<Db>::new(
                "SELECT EXISTS (SELECT 1 FROM effective_org_admins WHERE identity_id = ",
            );
            query
                .push_bind(identity)
                .push(" AND org_id = ")
                .push_bind(org)
                .push(")");
            Ok(query.build_query_scalar().fetch_one(&mut *conn).await?)
        })
    }

    /// The organization of an account, if it belongs to one.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn of_account(&self, account: i64) -> Result<Option<i64>, StoreError> {
        with_db!(&self.pool, |Db, conn, _dialect| {
            let mut query = QueryBuilder::<Db>::new("SELECT org_id FROM users WHERE id = ");
            query.push_bind(account);
            Ok(query
                .build_query_scalar()
                .fetch_optional(&mut *conn)
                .await?
                .flatten())
        })
    }

    /// Organizations of the identity's active team memberships.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn of_identity(&self, identity: i64) -> Result<Vec<OrgRecord>, StoreError> {
        with_db!(&self.pool, |Db, conn, _dialect| {
            let mut query = org_query::<Db>();
            query.push(" WHERE o.id IN (SELECT u.org_id FROM members m JOIN users u ON u.id = m.account_id
                            WHERE m.enabled AND m.identity_id = ")
                .push_bind(identity).push(") ORDER BY lower(o.name), o.id");
            Ok(query.build_query_as().fetch_all(&mut *conn).await?)
        })
    }

    /// Creates an organization and its first administrator atomically.
    ///
    /// # Errors
    /// Fails on an invalid or taken name, or if the admin cannot be added.
    pub async fn create(
        &self,
        name: &str,
        remark: Option<&str>,
        admin: NewOwner<'_>,
    ) -> Result<OrgRecord, StoreError> {
        let name = valid_name(name)?;
        let remark = remark.map(str::trim).filter(|value| !value.is_empty());
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            let id = insert_org_in!(Db, tx, dialect, name, remark);
            add_admin_in!(Db, tx, dialect, id, admin);
            let org = read_org!(Db, &mut *tx, id)?;
            tx.commit().await?;
            Ok(org)
        })
    }

    /// Changes an organization's name or remark. Pass `Some(None)` to clear the remark.
    ///
    /// # Errors
    /// Fails on an invalid or taken name, or if the organization is missing.
    pub async fn update(
        &self,
        id: i64,
        name: Option<&str>,
        remark: Option<Option<&str>>,
    ) -> Result<OrgRecord, StoreError> {
        let name = name.map(valid_name).transpose()?;
        let change_remark = remark.is_some();
        let remark = remark
            .flatten()
            .map(str::trim)
            .filter(|value| !value.is_empty());
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            lock_org!(Db, tx, dialect, id).ok_or_else(|| missing_org(id))?;
            let mut query = QueryBuilder::<Db>::new("UPDATE organizations SET name = coalesce(");
            query
                .push_bind(name)
                .push(", name), remark = CASE WHEN ")
                .push_bind(change_remark)
                .push(" THEN ")
                .push_bind(remark)
                .push(" ELSE remark END WHERE id = ")
                .push_bind(id);
            query
                .build()
                .execute(&mut *tx)
                .await
                .map_err(|error| duplicate_org(error, name.unwrap_or_default()))?;
            let org = read_org!(Db, &mut *tx, id)?;
            tx.commit().await?;
            Ok(org)
        })
    }

    /// Deletes an organization while retaining its teams, memberships and keys.
    ///
    /// # Errors
    /// Fails if the organization is missing, still has projects, or a write fails.
    pub async fn delete(&self, id: i64) -> Result<(), StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            lock_org!(Db, tx, dialect, id).ok_or_else(|| missing_org(id))?;
            let mut projects =
                QueryBuilder::<Db>::new("SELECT EXISTS (SELECT 1 FROM projects WHERE org_id = ");
            projects.push_bind(id).push(")");
            if projects
                .build_query_scalar::<bool>()
                .fetch_one(&mut *tx)
                .await?
            {
                return Err(StoreError::Invalid(
                    "organization still has projects".into(),
                ));
            }
            let mut query = QueryBuilder::<Db>::new("SELECT id FROM users WHERE org_id = ");
            query
                .push_bind(id)
                .push(" ORDER BY id")
                .push(dialect.for_update());
            let teams: Vec<i64> = query.build_query_scalar().fetch_all(&mut *tx).await?;
            let mut detach =
                QueryBuilder::<Db>::new("UPDATE users SET org_id = NULL WHERE org_id = ");
            detach.push_bind(id).build().execute(&mut *tx).await?;
            let mut delete = QueryBuilder::<Db>::new("DELETE FROM organizations WHERE id = ");
            delete.push_bind(id).build().execute(&mut *tx).await?;
            for team in teams {
                unbind_lost_in!(Db, tx, dialect, team);
            }
            tx.commit().await?;
            Ok(())
        })
    }

    /// Moves a team into an organization, or detaches it when `org` is `None`.
    ///
    /// # Errors
    /// Fails if the team or destination is invalid, the membership changed concurrently,
    /// or the changes cannot be committed.
    pub async fn set_team_org(&self, account: i64, org: Option<i64>) -> Result<(), StoreError> {
        self.move_team(account, org, None).await
    }

    /// Detaches a team only if it still belongs to the given organization.
    ///
    /// # Errors
    /// Fails if the team is no longer in the organization or a write fails.
    pub async fn remove_team(&self, org: i64, account: i64) -> Result<(), StoreError> {
        self.move_team(account, None, Some(org)).await
    }

    async fn move_team(
        &self,
        account: i64,
        org: Option<i64>,
        expected: Option<i64>,
    ) -> Result<(), StoreError> {
        let no_membership =
            |org| StoreError::NotFound(format!("account {account} is not in organization {org}"));
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            let mut query =
                QueryBuilder::<Db>::new("SELECT org_id, kind, platform FROM users WHERE id = ");
            query.push_bind(account);
            let old: Option<(Option<i64>, String, bool)> =
                query.build_query_as().fetch_optional(&mut *tx).await?;
            let previous = old
                .ok_or_else(|| {
                    expected.map_or_else(
                        || StoreError::NotFound(format!("account {account}")),
                        no_membership,
                    )
                })?
                .0;
            let mut organizations = [previous, org];
            organizations.sort_unstable();
            for (index, id) in organizations.into_iter().enumerate() {
                if let Some(id) = id
                    && (index == 0 || organizations[index - 1] != Some(id))
                {
                    let found = lock_org!(Db, tx, dialect, id);
                    if org == Some(id) && found.is_none() {
                        return Err(missing_org(id));
                    }
                }
            }
            query.reset().push_bind(account).push(dialect.for_update());
            let (current, kind, platform): (Option<i64>, String, bool) = query
                .build_query_as()
                .fetch_optional(&mut *tx)
                .await?
                .ok_or_else(|| StoreError::NotFound(format!("account {account}")))?;
            if let Some(expected) = expected
                && current != Some(expected)
            {
                return Err(no_membership(expected));
            }
            if previous != current {
                return Err(StoreError::Invalid(
                    "team organization changed concurrently; retry".into(),
                ));
            }
            if org.is_some() && (platform || kind != AccountKind::Team.as_str()) {
                return Err(StoreError::Invalid(
                    "only a team account can be in an organization".into(),
                ));
            }
            set_org_in!(Db, tx, account, org);
            unbind_lost_in!(Db, tx, dialect, account);
            tx.commit().await?;
            Ok(())
        })
    }

    /// Team account IDs in the organization, ordered by name.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn teams(&self, org: i64) -> Result<Vec<i64>, StoreError> {
        with_db!(&self.pool, |Db, conn, _dialect| {
            let mut query = QueryBuilder::<Db>::new("SELECT id FROM users WHERE org_id = ");
            query.push_bind(org).push(" ORDER BY lower(name), id");
            Ok(query.build_query_scalar().fetch_all(&mut *conn).await?)
        })
    }

    /// Creates a team, attaches it to an organization and adds its owner atomically.
    ///
    /// # Errors
    /// Fails if the organization is missing, the team name is invalid, or the owner cannot join.
    pub async fn create_team(
        &self,
        org: i64,
        name: &str,
        owner: NewOwner<'_>,
    ) -> Result<i64, StoreError> {
        let name = valid_account_name(name)?;
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            lock_org!(Db, tx, dialect, org).ok_or_else(|| missing_org(org))?;
            let account = insert_account_in!(
                Db,
                tx,
                name,
                Role::User,
                AccountKind::Team,
                BillingMode::Prepaid,
                None::<i64>
            );
            let identity = match owner {
                NewOwner::Existing(identity) => identity,
                NewOwner::New {
                    username,
                    display_name,
                    password_hash,
                } => {
                    insert_identity_in!(Db, tx, username, display_name, password_hash)
                }
            };
            add_membership!(Db, tx, dialect, identity, account, MemberRole::Owner);
            if let NewOwner::New { username, .. } = owner {
                create_personal_in!(Db, tx, identity, username);
            }
            set_org_in!(Db, tx, account, Some(org));
            tx.commit().await?;
            Ok(account)
        })
    }

    /// Explicit and inherited organization admins, ordered by username.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn admins(&self, org: i64) -> Result<Vec<OrgAdminRecord>, StoreError> {
        with_db!(&self.pool, |Db, conn, _dialect| {
            let mut query = QueryBuilder::<Db>::new(
                "SELECT a.org_id, a.identity_id, a.created_at, a.inherited <> 0 AS inherited,
                        i.username, i.display_name
                 FROM effective_org_admins a JOIN identities i ON i.id = a.identity_id WHERE a.org_id = ",
            );
            query
                .push_bind(org)
                .push(" ORDER BY lower(i.username), i.id");
            Ok(query.build_query_as().fetch_all(&mut *conn).await?)
        })
    }

    /// Adds an explicit administrator to an organization.
    ///
    /// # Errors
    /// Fails if the organization is missing, or the login is invalid or already an admin.
    pub async fn add_admin(&self, org: i64, admin: NewOwner<'_>) -> Result<i64, StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            lock_org!(Db, tx, dialect, org).ok_or_else(|| missing_org(org))?;
            let identity = add_admin_in!(Db, tx, dialect, org, admin);
            tx.commit().await?;
            Ok(identity)
        })
    }

    /// Removes an explicit organization administrator.
    ///
    /// # Errors
    /// Fails if the login has no explicit administrator role there or deletion fails.
    pub async fn remove_admin(&self, org: i64, identity: i64) -> Result<(), StoreError> {
        with_db!(&self.pool, |Db, conn, _dialect| {
            let mut query = QueryBuilder::<Db>::new("DELETE FROM org_admins WHERE org_id = ");
            query
                .push_bind(org)
                .push(" AND identity_id = ")
                .push_bind(identity);
            if query.build().execute(&mut *conn).await?.rows_affected() == 0 {
                return Err(StoreError::NotFound("organization admin".into()));
            }
            Ok(())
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
    async fn an_organization_groups_teams_and_has_admins() {
        let s = store().await;
        let (m, o) = (s.members(), s.orgs());
        // Made with a new admin: they have a personal account to start.
        let acme = o
            .create(
                "Acme",
                Some("HQ"),
                NewOwner::New {
                    username: "ada",
                    display_name: None,
                    password_hash: "h",
                },
            )
            .await
            .unwrap();
        assert_eq!((acme.teams, acme.admins), (0, 1));
        let ada = m.identity_by_name("ada").await.unwrap().unwrap().id;
        assert_eq!(m.of_identity(ada).await.unwrap().len(), 1);
        assert!(o.is_admin(ada, acme.id).await.unwrap());
        assert!(
            o.create("acme", None, NewOwner::Existing(ada))
                .await
                .is_err(),
            "names are unique"
        );

        // Its admin makes a team in it, for a new owner.
        let lab = o
            .create_team(
                acme.id,
                "lab",
                NewOwner::New {
                    username: "lee",
                    display_name: None,
                    password_hash: "h",
                },
            )
            .await
            .unwrap();
        assert_eq!(o.of_account(lab).await.unwrap(), Some(acme.id));
        assert_eq!(o.teams(acme.id).await.unwrap(), [lab]);
        let lee = m.identity_by_name("lee").await.unwrap().unwrap().id;
        let orgs: Vec<_> = o
            .of_identity(lee)
            .await
            .unwrap()
            .into_iter()
            .map(|x| x.name)
            .collect();
        assert_eq!(orgs, ["Acme"]);

        // A personal account is in no organization.
        let mine = m.of_identity(lee).await.unwrap();
        let personal = mine
            .iter()
            .find(|r| r.kind == AccountKind::Personal)
            .unwrap();
        assert!(
            o.set_team_org(personal.account_id, Some(acme.id))
                .await
                .is_err()
        );

        // A team is in one organization: setting another moves it.
        let beta = o
            .create("Beta", None, NewOwner::Existing(ada))
            .await
            .unwrap();
        o.set_team_org(lab, Some(beta.id)).await.unwrap();
        assert!(o.teams(acme.id).await.unwrap().is_empty());
        assert_eq!(o.teams(beta.id).await.unwrap(), [lab]);

        // Deleting an organization leaves its teams, out of it.
        o.delete(beta.id).await.unwrap();
        assert_eq!(o.of_account(lab).await.unwrap(), None);
        assert!(
            m.of_identity(lee)
                .await
                .unwrap()
                .iter()
                .any(|r| r.account_id == lab)
        );

        // Admins come and go; a platform login is never one.
        o.add_admin(acme.id, NewOwner::Existing(lee)).await.unwrap();
        assert!(o.add_admin(acme.id, NewOwner::Existing(lee)).await.is_err());
        assert_eq!(o.admins(acme.id).await.unwrap().len(), 2);
        o.remove_admin(acme.id, lee).await.unwrap();
        let p = m.platform_account().await.unwrap();
        let op = m
            .create(p, "op", None, "h", MemberRole::Owner)
            .await
            .unwrap();
        let op = m.get(op).await.unwrap().identity_id;
        assert!(o.add_admin(acme.id, NewOwner::Existing(op)).await.is_err());
    }
}
