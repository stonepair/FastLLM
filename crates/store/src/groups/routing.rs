//! Group metadata, membership and model order shared by the database backends.

use std::collections::{BTreeMap, HashMap};

use sqlx::{Connection, Database, FromRow, QueryBuilder};

use super::{
    ClaudeApproval, GroupRecord, GroupRef, Member, ModelOrder, Place, Visibility, validate_name,
};
use crate::error::StoreError;
use crate::repository::{RepositoryPool, read_tx, with_db, write_tx};
use crate::upstreams::UpstreamRef;

/// Group routing configuration and access grants.
#[derive(Debug, Clone)]
pub struct RoutingGroups {
    pub(super) pool: RepositoryPool,
}

#[derive(FromRow)]
struct GroupRow {
    id: i64,
    uid: String,
    sid: String,
    name: String,
    description: Option<String>,
    created_at: i64,
    price_ratio: i64,
    visibility: String,
    settings: String,
}

#[derive(Default, serde::Deserialize)]
#[serde(default)]
struct GroupSettings {
    claude_approval: ClaudeApproval,
}

impl From<GroupRow> for GroupRecord {
    fn from(r: GroupRow) -> Self {
        Self {
            claude_approval: serde_json::from_str::<GroupSettings>(&r.settings)
                .map(|settings| settings.claude_approval)
                .unwrap_or_default(),
            id: r.id,
            uid: r.uid,
            sid: r.sid,
            name: r.name,
            description: r.description,
            created_at: r.created_at,
            price_ratio: r.price_ratio,
            visibility: Visibility::from_name(&r.visibility).unwrap_or_default(),
            upstreams: Vec::new(),
            api_keys: Vec::new(),
            disabled_models: Vec::new(),
        }
    }
}

fn list_groups(
    rows: Vec<GroupRow>,
    members: Vec<(i64, i64, i64, i64)>,
    bindings: Vec<(i64, i64)>,
    disabled: Vec<(i64, String)>,
) -> Vec<GroupRecord> {
    let mut groups: Vec<_> = rows.into_iter().map(GroupRecord::from).collect();
    let index: HashMap<_, _> = groups.iter().enumerate().map(|(i, g)| (g.id, i)).collect();
    for (id, upstream, priority, weight) in members {
        if let Some(&i) = index.get(&id) {
            groups[i].upstreams.push(Member {
                upstream,
                place: Place {
                    priority,
                    weight: u32::try_from(weight).unwrap_or(0),
                },
            });
        }
    }
    for (id, key) in bindings {
        if let Some(&i) = index.get(&id) {
            groups[i].api_keys.push(key);
        }
    }
    for (id, model) in disabled {
        if let Some(&i) = index.get(&id) {
            groups[i].disabled_models.push(model);
        }
    }
    groups
}

macro_rules! resolve_group {
    ($db:ty, $conn:expr, $dialect:ident, $group:expr, $lock:expr) => {{
        let group: &GroupRef = $group;
        let mut query = QueryBuilder::<$db>::new("SELECT id FROM ");
        query.push($dialect.groups_table()).push(" WHERE ");
        match group {
            GroupRef::Id(id) => {
                query.push("id = ").push_bind(id);
            }
            GroupRef::Uid(uid) => {
                query.push("uid = ").push_bind(uid);
            }
            GroupRef::Name(name) => {
                query.push("name = ").push_bind(name);
            }
        }
        if $lock {
            query.push($dialect.for_update());
        }
        query
            .build_query_scalar::<i64>()
            .fetch_optional($conn)
            .await?
            .ok_or_else(|| StoreError::NotFound(group.to_string()))?
    }};
}

pub(super) use resolve_group;

// Lock the groups before account and API key rows so grant changes and
// deletes serialize with writes that reference those groups.
macro_rules! lock_groups {
    ($db:ty, $tx:ident, $dialect:ident, $groups:expr) => {{
        let mut groups: Vec<i64> = $groups;
        groups.sort_unstable();
        groups.dedup();
        if !matches!($dialect, crate::query::Dialect::Sqlite) {
            for group in &groups {
                let mut query = sqlx::QueryBuilder::<$db>::new("SELECT id FROM ");
                query
                    .push($dialect.groups_table())
                    .push(" WHERE id = ")
                    .push_bind(group)
                    .push($dialect.for_update());
                query
                    .build_query_scalar::<i64>()
                    .fetch_optional(&mut *$tx)
                    .await?;
            }
        }
        groups
    }};
}

pub(crate) use lock_groups;

macro_rules! resolve_upstream {
    ($db:ty, $conn:expr, $upstream:expr) => {{
        let upstream: &UpstreamRef = $upstream;
        let mut query = QueryBuilder::<$db>::new("SELECT id FROM upstreams WHERE ");
        match upstream {
            UpstreamRef::Id(id) => {
                query.push("id = ").push_bind(id);
            }
            UpstreamRef::Uid(uid) => {
                query.push("uid = ").push_bind(uid);
            }
            UpstreamRef::Name(name) => {
                query.push("name = ").push_bind(name);
            }
        }
        query
            .build_query_scalar::<i64>()
            .fetch_optional($conn)
            .await?
            .ok_or_else(|| StoreError::NotFound(upstream.to_string()))?
    }};
}

macro_rules! current_place {
    ($db:ty, $tx:ident, $group:expr, $upstream:expr) => {{
        let mut query = QueryBuilder::<$db>::new(
            "SELECT priority, weight FROM group_members WHERE group_id = ",
        );
        query
            .push_bind($group)
            .push(" AND upstream_id = ")
            .push_bind($upstream);
        query
            .build_query_as::<(i64, i64)>()
            .fetch_optional(&mut *$tx)
            .await?
    }};
}

pub(crate) use current_place;

macro_rules! move_member {
    ($db:ty, $tx:ident, $group:expr, $upstream:expr, $place:expr) => {{
        let place: Place = $place;
        let mut query = QueryBuilder::<$db>::new("UPDATE group_members SET priority = ");
        query
            .push_bind(place.priority)
            .push(", weight = ")
            .push_bind(i64::from(place.weight))
            .push(" WHERE group_id = ")
            .push_bind($group)
            .push(" AND upstream_id = ")
            .push_bind($upstream);
        query.build().execute(&mut *$tx).await?.rows_affected()
    }};
}

macro_rules! add_member {
    ($db:ty, $tx:ident, $group:expr, $member:expr, $place:expr) => {{
        let place: Place = $place;
        let mut query = QueryBuilder::<$db>::new(
            "INSERT INTO group_members (group_id, upstream_id, priority, weight) ",
        );
        query.push_values(std::iter::once(()), |mut row, ()| {
            row.push_bind($group)
                .push_bind($member)
                .push_bind(place.priority)
                .push_bind(i64::from(place.weight));
        });
        query.build().execute(&mut *$tx).await?;
    }};
}

pub(crate) use add_member;

fn delete_model<Db: Database>(class: ModelEntry) -> QueryBuilder<Db> {
    QueryBuilder::new(match class {
        ModelEntry::Order => "DELETE FROM group_model_order WHERE group_id = ",
        ModelEntry::Disabled => "DELETE FROM group_disabled_models WHERE group_id = ",
    })
}

#[derive(Clone, Copy)]
enum ModelEntry {
    Order,
    Disabled,
}

fn duplicate_group(error: sqlx::Error, name: &str) -> StoreError {
    match &error {
        sqlx::Error::Database(db) if db.is_unique_violation() => {
            StoreError::Invalid(format!("group `{name}` already exists"))
        }
        _ => error.into(),
    }
}

impl RoutingGroups {
    pub(crate) fn new(pool: RepositoryPool) -> Self {
        Self { pool }
    }

    /// Creates a new group.
    ///
    /// # Errors
    /// Fails on an invalid or taken name, or a database error.
    pub async fn create(&self, name: &str, description: Option<&str>) -> Result<i64, StoreError> {
        let name = validate_name(name)?;
        let uid = uuid::Uuid::now_v7().to_string();
        let description = description.map(str::trim).filter(|value| !value.is_empty());
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            let mut insert = QueryBuilder::<Db>::new("INSERT INTO ");
            insert
                .push(dialect.groups_table())
                .push(" (uid, name, description) ");
            insert.push_values(std::iter::once(()), |mut row, ()| {
                row.push_bind(&uid).push_bind(name).push_bind(description);
            });
            insert
                .build()
                .execute(&mut *tx)
                .await
                .map_err(|err| duplicate_group(err, name))?;
            let id = resolve_group!(Db, &mut *tx, dialect, &GroupRef::Uid(uid), false);
            tx.commit().await?;
            Ok(id)
        })
    }

    /// Lists group metadata, members and key bindings from a single snapshot.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn list(&self) -> Result<Vec<GroupRecord>, StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = read_tx!(conn, dialect);
            let mut query = QueryBuilder::<Db>::new(
                "SELECT id, uid, sid, name, description, created_at, price_ratio, visibility, settings FROM ",
            );
            query.push(dialect.groups_table()).push(" ORDER BY name");
            let rows = query.build_query_as().fetch_all(&mut *tx).await?;
            let members = sqlx::query_as(
                "SELECT group_id, upstream_id, priority, weight FROM group_members ORDER BY upstream_id",
            ).fetch_all(&mut *tx).await?;
            let keys = sqlx::query_as(
                "SELECT group_id, api_key_id FROM api_key_groups ORDER BY api_key_id",
            )
            .fetch_all(&mut *tx)
            .await?;
            let disabled = sqlx::query_as(
                "SELECT group_id, model FROM group_disabled_models ORDER BY group_id, model",
            )
            .fetch_all(&mut *tx)
            .await?;
            tx.commit().await?;
            Ok(list_groups(rows, members, keys, disabled))
        })
    }

    /// Group identity and settings for the caller's already authorized groups.
    pub async fn claude_groups(&self, groups: &[i64]) -> Result<Vec<GroupRecord>, StoreError> {
        if groups.is_empty() {
            return Ok(Vec::new());
        }
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut query = QueryBuilder::<Db>::new(
                "SELECT id, uid, sid, name, description, created_at, price_ratio, visibility, settings FROM ",
            );
            query.push(dialect.groups_table()).push(" WHERE id IN (");
            {
                let mut ids = query.separated(", ");
                for id in groups {
                    ids.push_bind(*id);
                }
            }
            query.push(")");
            let rows: Vec<GroupRow> = query.build_query_as().fetch_all(&mut *conn).await?;
            Ok(rows.into_iter().map(GroupRecord::from).collect())
        })
    }

    /// Changes only the approval settings, checking the approval target in the same transaction.
    pub async fn set_claude_approval(
        &self,
        id: i64,
        approval: &ClaudeApproval,
    ) -> Result<(), StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            resolve_group!(Db, &mut *tx, dialect, &GroupRef::Id(id), true);
            if let ClaudeApproval::Model { upstream, model } = approval {
                let mut check = QueryBuilder::<Db>::new(
                    "SELECT u.id FROM group_members g JOIN upstreams u ON u.id = g.upstream_id JOIN upstream_models m ON m.upstream_id = u.id WHERE g.group_id = ",
                );
                check
                    .push_bind(id)
                    .push(" AND u.id = ")
                    .push_bind(*upstream)
                    .push(" AND m.model = ")
                    .push_bind(model.as_str());
                if check
                    .build_query_scalar::<i64>()
                    .fetch_optional(&mut *tx)
                    .await?
                    .is_none()
                {
                    return Err(StoreError::Invalid(
                        "approval model must be configured on an upstream in this group".into(),
                    ));
                }
            }
            let mut read = QueryBuilder::<Db>::new("SELECT settings FROM ");
            read.push(dialect.groups_table())
                .push(" WHERE id = ")
                .push_bind(id);
            let current: String = read.build_query_scalar().fetch_one(&mut *tx).await?;
            let invalid = |error: serde_json::Error| {
                StoreError::Invalid(format!("invalid group settings: {error}"))
            };
            let mut settings: serde_json::Map<String, serde_json::Value> =
                serde_json::from_str(&current).map_err(invalid)?;
            if matches!(approval, ClaudeApproval::Off) {
                settings.remove("claude_approval");
            } else {
                settings.insert(
                    "claude_approval".into(),
                    serde_json::to_value(approval).map_err(invalid)?,
                );
            }
            let mut query = QueryBuilder::<Db>::new("UPDATE ");
            query
                .push(dialect.groups_table())
                .push(" SET settings = ")
                .push_bind(serde_json::to_string(&settings).map_err(invalid)?)
                .push(" WHERE id = ")
                .push_bind(id);
            query.build().execute(&mut *tx).await?;
            tx.commit().await?;
            Ok(())
        })
    }

    /// Resolves a group's id, UUID or name.
    ///
    /// # Errors
    /// Fails when the group is missing or the database fails.
    pub async fn resolve(&self, group: &GroupRef) -> Result<i64, StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            Ok(resolve_group!(Db, &mut *conn, dialect, group, false))
        })
    }

    /// Renames a group.
    ///
    /// # Errors
    /// Fails if the group is missing or the new name is invalid or taken.
    pub async fn rename(&self, group: &GroupRef, name: &str) -> Result<(), StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            let id = resolve_group!(Db, &mut *tx, dialect, group, true);
            let name = validate_name(name)?;
            let mut query = QueryBuilder::<Db>::new("UPDATE ");
            query
                .push(dialect.groups_table())
                .push(" SET name = ")
                .push_bind(name)
                .push(" WHERE id = ")
                .push_bind(id);
            query
                .build()
                .execute(&mut *tx)
                .await
                .map_err(|err| duplicate_group(err, name))?;
            tx.commit().await?;
            Ok(())
        })
    }

    /// Replaces a group's description. A blank description clears it.
    ///
    /// # Errors
    /// Fails if the group is missing or the database fails.
    pub async fn describe(&self, group: &GroupRef, description: &str) -> Result<(), StoreError> {
        let description = description.trim();
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            let id = resolve_group!(Db, &mut *tx, dialect, group, true);
            let mut query = QueryBuilder::<Db>::new("UPDATE ");
            query
                .push(dialect.groups_table())
                .push(" SET description = ")
                .push_bind((!description.is_empty()).then_some(description))
                .push(" WHERE id = ")
                .push_bind(id);
            query.build().execute(&mut *tx).await?;
            tx.commit().await?;
            Ok(())
        })
    }

    /// Adds an upstream or moves its existing membership.
    ///
    /// # Errors
    /// Fails if the group or upstream is missing, or the database fails.
    pub async fn add_upstream(
        &self,
        group: &GroupRef,
        upstream: &UpstreamRef,
        place: Place,
    ) -> Result<(), StoreError> {
        self.place_upstream(group, upstream, place, true).await
    }

    /// Adds a new membership without changing an existing one.
    ///
    /// # Errors
    /// Fails if the group or upstream is missing, or the database fails.
    pub async fn join(&self, group: i64, upstream: i64, place: Place) -> Result<bool, StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            resolve_group!(Db, &mut *tx, dialect, &GroupRef::Id(group), true);
            if current_place!(Db, tx, group, upstream).is_some() {
                return Ok(false);
            }
            add_member!(Db, tx, group, upstream, place);
            tx.commit().await?;
            Ok(true)
        })
    }

    /// Moves an existing membership.
    ///
    /// # Errors
    /// Fails if the membership is missing or the database fails.
    pub async fn set_place(
        &self,
        group: &GroupRef,
        upstream: &UpstreamRef,
        place: Place,
    ) -> Result<(), StoreError> {
        self.place_upstream(group, upstream, place, false).await
    }

    async fn place_upstream(
        &self,
        group: &GroupRef,
        upstream: &UpstreamRef,
        place: Place,
        add: bool,
    ) -> Result<(), StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            let group_id = resolve_group!(Db, &mut *tx, dialect, group, true);
            let upstream_id = resolve_upstream!(Db, &mut *tx, upstream);
            match current_place!(Db, tx, group_id, upstream_id) {
                Some((priority, weight))
                    if (priority, weight) != (place.priority, i64::from(place.weight)) =>
                {
                    move_member!(Db, tx, group_id, upstream_id, place);
                }
                Some(_) => {}
                None if add => add_member!(Db, tx, group_id, upstream_id, place),
                None => return Err(StoreError::NotFound(format!("{upstream} in {group}"))),
            }
            tx.commit().await?;
            Ok(())
        })
    }

    /// Removes a membership. The database's membership trigger clears its model orders.
    ///
    /// # Errors
    /// Fails if the membership is missing or the database fails.
    pub async fn remove_upstream(
        &self,
        group: &GroupRef,
        upstream: &UpstreamRef,
    ) -> Result<(), StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            let group_id = resolve_group!(Db, &mut *tx, dialect, group, true);
            let upstream_id = resolve_upstream!(Db, &mut *tx, upstream);
            let mut delete = QueryBuilder::<Db>::new("DELETE FROM group_members WHERE group_id = ");
            delete
                .push_bind(group_id)
                .push(" AND upstream_id = ")
                .push_bind(upstream_id);
            if delete.build().execute(&mut *tx).await?.rows_affected() == 0 {
                return Err(StoreError::NotFound(format!("{upstream} in {group}")));
            }
            tx.commit().await?;
            Ok(())
        })
    }

    /// Memberships grouped by upstream, with each group's failover settings.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn memberships(&self) -> Result<HashMap<i64, Vec<(i64, Place)>>, StoreError> {
        with_db!(&self.pool, |Db, conn, _dialect| {
            let mut query = QueryBuilder::<Db>::new(
                "SELECT upstream_id, group_id, priority, weight FROM group_members ORDER BY group_id",
            );
            let rows = query
                .build_query_as::<(i64, i64, i64, i64)>()
                .fetch_all(&mut *conn)
                .await?;
            let mut groups: HashMap<i64, Vec<_>> = HashMap::new();
            for (upstream, group, priority, weight) in rows {
                groups.entry(upstream).or_default().push((
                    group,
                    Place {
                        priority,
                        weight: u32::try_from(weight).unwrap_or(0),
                    },
                ));
            }
            Ok(groups)
        })
    }

    /// Model-specific order overrides for all groups.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn model_orders(&self) -> Result<Vec<ModelOrder>, StoreError> {
        with_db!(&self.pool, |Db, conn, _dialect| {
            let mut query = QueryBuilder::<Db>::new(
                "SELECT group_id, model, upstream_id, priority, weight FROM group_model_order ORDER BY upstream_id",
            );
            let rows = query
                .build_query_as::<(i64, String, i64, i64, i64)>()
                .fetch_all(&mut *conn)
                .await?;
            let mut orders: BTreeMap<(i64, String), Vec<Member>> = BTreeMap::new();
            for (id, model, upstream, priority, weight) in rows {
                orders.entry((id, model)).or_default().push(Member {
                    upstream,
                    place: Place {
                        priority,
                        weight: u32::try_from(weight).unwrap_or(0),
                    },
                });
            }
            Ok(orders
                .into_iter()
                .map(|((group, model), upstreams)| ModelOrder {
                    group,
                    model,
                    upstreams,
                })
                .collect())
        })
    }

    /// Models withheld by each group.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn disabled_models(&self) -> Result<Vec<(i64, String)>, StoreError> {
        with_db!(&self.pool, |Db, conn, _dialect| {
            let mut query = QueryBuilder::<Db>::new(
                "SELECT group_id, model FROM group_disabled_models ORDER BY group_id, model",
            );
            Ok(query.build_query_as().fetch_all(&mut *conn).await?)
        })
    }

    /// Replaces the model's group-specific order in one transaction.
    ///
    /// # Errors
    /// Fails on an empty model or order, an upstream not serving the model,
    /// or a database error.
    pub async fn set_model_order(
        &self,
        group: &GroupRef,
        model: &str,
        upstreams: &[(i64, Place)],
    ) -> Result<(), StoreError> {
        let model = model.trim();
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            let id = resolve_group!(Db, &mut *tx, dialect, group, true);
            if model.is_empty() {
                return Err(StoreError::Invalid("the model is empty".into()));
            }
            if upstreams.is_empty() {
                return Err(StoreError::Invalid(format!(
                    "no upstreams to order for `{model}`; clear its order instead"
                )));
            }
            let order: BTreeMap<_, _> = upstreams.iter().copied().collect();
            // Upstream writes and deletions lock these rows. Lock in id
            // order so another group changing an overlapping order can wait.
            for upstream in order.keys() {
                let mut lock = QueryBuilder::<Db>::new("SELECT id FROM upstreams WHERE id = ");
                lock.push_bind(upstream).push(dialect.for_update());
                lock.build_query_scalar::<i64>()
                    .fetch_optional(&mut *tx)
                    .await?;
                let mut query = QueryBuilder::<Db>::new(
                    "SELECT EXISTS (SELECT 1 FROM group_members g JOIN upstream_models m
                     ON m.upstream_id = g.upstream_id WHERE g.group_id = ",
                );
                query
                    .push_bind(id)
                    .push(" AND g.upstream_id = ")
                    .push_bind(upstream)
                    .push(" AND m.model = ")
                    .push_bind(model)
                    .push(")");
                if !query
                    .build_query_scalar::<bool>()
                    .fetch_one(&mut *tx)
                    .await?
                {
                    return Err(StoreError::Invalid(format!(
                        "upstream {upstream} is not in {group} serving `{model}`"
                    )));
                }
            }
            let mut delete = delete_model::<Db>(ModelEntry::Order);
            delete.push_bind(id).push(" AND model = ").push_bind(model);
            delete.build().execute(&mut *tx).await?;
            for (upstream, at) in order {
                let mut insert = QueryBuilder::<Db>::new(
                    "INSERT INTO group_model_order (group_id, model, upstream_id, priority, weight) ",
                );
                insert.push_values(std::iter::once(()), |mut row, ()| {
                    row.push_bind(id)
                        .push_bind(model)
                        .push_bind(upstream)
                        .push_bind(at.priority)
                        .push_bind(i64::from(at.weight));
                });
                insert.build().execute(&mut *tx).await?;
            }
            tx.commit().await?;
            Ok(())
        })
    }

    /// Enables or withholds a model in this group. Returns whether it changed.
    ///
    /// # Errors
    /// Fails if the model is blank, the group is missing or the database fails.
    pub async fn set_model_enabled(
        &self,
        group: &GroupRef,
        model: &str,
        on: bool,
    ) -> Result<bool, StoreError> {
        let model = model.trim();
        if on {
            return self.clear_model(group, model, ModelEntry::Disabled).await;
        }
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            let id = resolve_group!(Db, &mut *tx, dialect, group, true);
            if model.is_empty() {
                return Err(StoreError::Invalid("the model is empty".into()));
            }
            let mut find = QueryBuilder::<Db>::new(
                "SELECT EXISTS (SELECT 1 FROM group_disabled_models WHERE group_id = ",
            );
            find.push_bind(id)
                .push(" AND model = ")
                .push_bind(model)
                .push(")");
            if find
                .build_query_scalar::<bool>()
                .fetch_one(&mut *tx)
                .await?
            {
                return Ok(false);
            }
            let mut insert =
                QueryBuilder::<Db>::new("INSERT INTO group_disabled_models (group_id, model) ");
            insert.push_values(std::iter::once(()), |mut row, ()| {
                row.push_bind(id).push_bind(model);
            });
            insert.build().execute(&mut *tx).await?;
            tx.commit().await?;
            Ok(true)
        })
    }

    /// Restores the group's default order for the model.
    ///
    /// # Errors
    /// Fails if the group is missing or the database fails.
    pub async fn clear_model_order(
        &self,
        group: &GroupRef,
        model: &str,
    ) -> Result<bool, StoreError> {
        self.clear_model(group, model.trim(), ModelEntry::Order)
            .await
    }

    async fn clear_model(
        &self,
        group: &GroupRef,
        model: &str,
        class: ModelEntry,
    ) -> Result<bool, StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            let id = resolve_group!(Db, &mut *tx, dialect, group, true);
            if matches!(class, ModelEntry::Disabled) && model.is_empty() {
                return Err(StoreError::Invalid("the model is empty".into()));
            }
            let mut delete = delete_model::<Db>(class);
            delete.push_bind(id).push(" AND model = ").push_bind(model);
            let changed = delete.build().execute(&mut *tx).await?.rows_affected() != 0;
            tx.commit().await?;
            Ok(changed)
        })
    }
}
