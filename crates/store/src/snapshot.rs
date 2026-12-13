//! Consistent authentication and routing snapshots for all storage backends.

use std::collections::{BTreeMap, HashMap};

use fastllm_core::settings::{Level, Values};
use sqlx::Connection;

use crate::api_keys::load_active_keys;
use crate::network::NetworkStore;
use crate::projects::{assemble_limits, load_models};
use crate::repository::{RepositoryPool, read_tx, with_db};
use crate::settings::{Scope, read_settings};
use crate::upstreams::{UpstreamKeyRow, UpstreamRow, assemble_upstreams, select_upstream_rows};
use crate::{
    ActiveApiKey, GroupMember, ModelOrder, Place, ProjectLimits, SecretKey, StoreError,
    UpstreamRecord,
};

/// Persisted configuration used to build a relay routing snapshot.
#[derive(Debug)]
pub struct RoutingSnapshot {
    pub upstreams: Vec<UpstreamRecord>,
    pub memberships: HashMap<i64, Vec<(i64, Place)>>,
    pub model_orders: Vec<ModelOrder>,
    pub disabled_models: Vec<(i64, String)>,
}

/// Persisted configuration used to build a relay authentication snapshot.
#[derive(Debug)]
pub struct AuthSnapshot {
    pub api_keys: Vec<ActiveApiKey>,
    pub projects: Vec<ProjectLimits>,
    pub platform: Values,
}

type PlacementRow = (i64, i64, i64, i64);
type ModelOrderRow = (i64, String, i64, i64, i64);

struct RoutingRows {
    upstreams: Vec<UpstreamRow>,
    models: Vec<(i64, String, Option<String>)>,
    keys: Vec<UpstreamKeyRow>,
    placements: Vec<PlacementRow>,
    orders: Vec<ModelOrderRow>,
    disabled_models: Vec<(i64, String)>,
}

fn routing_snapshot(rows: RoutingRows, key: &SecretKey) -> Result<RoutingSnapshot, StoreError> {
    let upstreams = assemble_upstreams(rows.upstreams, rows.models, rows.keys, key)?;
    let mut memberships: HashMap<i64, Vec<_>> = HashMap::new();
    for (upstream, group, priority, weight) in rows.placements {
        memberships.entry(upstream).or_default().push((
            group,
            Place {
                priority,
                weight: u32::try_from(weight).unwrap_or(0),
            },
        ));
    }
    let mut model_orders: BTreeMap<_, Vec<_>> = BTreeMap::new();
    for (group, model, upstream, priority, weight) in rows.orders {
        model_orders
            .entry((group, model))
            .or_default()
            .push(GroupMember {
                upstream,
                place: Place {
                    priority,
                    weight: u32::try_from(weight).unwrap_or(0),
                },
            });
    }
    Ok(RoutingSnapshot {
        upstreams,
        memberships,
        model_orders: model_orders
            .into_iter()
            .map(|((group, model), upstreams)| ModelOrder {
                group,
                model,
                upstreams,
            })
            .collect(),
        disabled_models: rows.disabled_models,
    })
}

// Each call runs in one read-only
// snapshot, so a concurrent writer cannot mix old keys with new group scopes.
macro_rules! auth_rows {
    ($db:ty, $tx:ident, $dialect:expr) => {{
        let keys = load_active_keys!($db, &mut *$tx, $dialect);
        let projects = sqlx::query_as("SELECT id, rpm_limit, tpm_limit FROM projects ORDER BY id")
            .fetch_all(&mut *$tx)
            .await?;
        let (models, limits) = load_models!($db, &mut *$tx, $dialect, None);
        let platform = read_settings!($db, &mut *$tx, Scope::Platform, $dialect.setting_key());
        $tx.commit().await?;

        Ok(AuthSnapshot {
            api_keys: keys,
            projects: assemble_limits(projects, models, limits),
            platform: Values::new(Level::Platform, platform),
        })
    }};
}

macro_rules! route_rows {
    ($db:ty, $tx:ident, $dialect:expr, $key:ident) => {{
        let (upstreams, models, keys) = select_upstream_rows!($db, $tx, $dialect, None);
        let groups = sqlx::query_as(
            "SELECT upstream_id, group_id, priority, weight FROM group_members ORDER BY group_id",
        )
        .fetch_all(&mut *$tx)
        .await?;
        let orders = sqlx::query_as(
            "SELECT group_id, model, upstream_id, priority, weight FROM group_model_order
             ORDER BY group_id, model, upstream_id",
        )
        .fetch_all(&mut *$tx)
        .await?;
        let disabled = sqlx::query_as(
            "SELECT group_id, model FROM group_disabled_models ORDER BY group_id, model",
        )
        .fetch_all(&mut *$tx)
        .await?;
        $tx.commit().await?;

        routing_snapshot(
            RoutingRows {
                upstreams,
                models,
                keys,
                placements: groups,
                orders,
                disabled_models: disabled,
            },
            $key,
        )
    }};
}

async fn load_auth(pool: &RepositoryPool) -> Result<AuthSnapshot, StoreError> {
    with_db!(pool, |Db, conn, dialect| {
        let mut tx = read_tx!(conn, dialect);
        auth_rows!(Db, tx, dialect)
    })
}

async fn load_routes(
    pool: &RepositoryPool,
    key: &SecretKey,
) -> Result<RoutingSnapshot, StoreError> {
    with_db!(pool, |Db, conn, dialect| {
        let mut tx = read_tx!(conn, dialect);
        route_rows!(Db, tx, dialect, key)
    })
}

impl crate::Store {
    /// Loads the relay's keys, project limits and settings from one database snapshot.
    ///
    /// # Errors
    /// Fails on a database error or a malformed key hash.
    pub async fn auth_snapshot(&self) -> Result<AuthSnapshot, StoreError> {
        Box::pin(load_auth(&self.repository_pool())).await
    }

    /// Loads upstreams, credentials and group routing rules from one database snapshot.
    ///
    /// # Errors
    /// Fails on a database error or an unreadable credential.
    pub async fn routing_snapshot(&self) -> Result<RoutingSnapshot, StoreError> {
        Box::pin(load_routes(&self.repository_pool(), &self.key)).await
    }
}

impl NetworkStore {
    /// Loads the relay's keys, project limits and settings from one database snapshot.
    ///
    /// # Errors
    /// Fails on a database error or a malformed key hash.
    pub async fn auth_snapshot(&self) -> Result<AuthSnapshot, StoreError> {
        Box::pin(load_auth(&self.repository_pool())).await
    }

    /// Loads upstreams, credentials and group routing rules from one database snapshot.
    ///
    /// # Errors
    /// Fails on a database error or an unreadable credential.
    pub async fn routing_snapshot(&self, key: &SecretKey) -> Result<RoutingSnapshot, StoreError> {
        load_routes(&self.repository_pool(), key).await
    }
}
