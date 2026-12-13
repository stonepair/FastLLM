//! Projects: a budget, models and per-minute limits in an organization,
//! given to some of its teams. The project budget caps what its API keys
//! spend together, and each request is billed to its account.

use std::collections::{BTreeSet, HashMap};

use sqlx::{Connection, Database, Encode, FromRow, QueryBuilder, Type};

use crate::error::StoreError;
use crate::orgs::{insert_org_in, lock_org};
use crate::query::Dialect;
use crate::repository::{RepositoryPool, allocate_collaboration_id, read_tx, with_db, write_tx};
use fastllm_core::quota::{Period, Quota};

/// A project, as stored, with how many teams and API keys it has.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectRecord {
    pub id: i64,
    /// Short public id, `prj_` and ten hex digits: what the console's
    /// links use. Set by the database on insert; never changes.
    pub sid: String,
    pub org_id: i64,
    pub org_sid: String,
    pub org_name: String,
    pub name: String,
    pub description: Option<String>,
    /// `key: value` pairs.
    pub metadata: Vec<(String, String)>,
    pub enabled: bool,
    /// Total and period budget, micro-USD, with what was spent.
    pub quota: Quota,
    pub rpm_limit: Option<u32>,
    pub tpm_limit: Option<u64>,
    /// Models its API keys may use, by name; empty: any.
    pub models: Vec<String>,
    /// Per-minute limits per model, by model.
    pub model_limits: Vec<ModelLimit>,
    /// Team account ids it is given to.
    pub teams: Vec<i64>,
    pub api_keys: i64,
    pub created_at: i64,
}

/// One model's per-minute limits across a project's API keys.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelLimit {
    pub model: String,
    pub rpm_limit: Option<u32>,
    pub tpm_limit: Option<u64>,
}

/// A project's settings, as an admin edits them. `None` leaves a field.
#[derive(Debug, Clone, Default)]
pub struct ProjectUpdate {
    pub name: Option<String>,
    /// `Some(None)` clears it.
    pub description: Option<Option<String>>,
    pub metadata: Option<Vec<(String, String)>>,
    pub enabled: Option<bool>,
    /// `Some(None)`: no total budget.
    pub quota: Option<Option<i64>>,
    /// `Some(None)`: no period budget.
    pub period: Option<Option<(Period, i64)>>,
    pub rpm_limit: Option<Option<u32>>,
    pub tpm_limit: Option<Option<u64>>,
    /// Replaces the list; empty: any model.
    pub models: Option<Vec<String>>,
    /// Replaces the list.
    pub model_limits: Option<Vec<ModelLimit>>,
}

/// A project's limits as the relay holds them, for its API keys.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectLimits {
    pub id: i64,
    pub rpm_limit: Option<u32>,
    pub tpm_limit: Option<u64>,
    /// Models its API keys may use; empty: any.
    pub models: Vec<String>,
    pub model_limits: Vec<ModelLimit>,
}

/// Project storage shared by all databases.
#[derive(Debug, Clone)]
pub struct Projects {
    pool: RepositoryPool,
}

fn valid_name(name: &str) -> Result<&str, StoreError> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 64 {
        return Err(StoreError::Invalid(
            "project name must be 1 to 64 characters".into(),
        ));
    }
    Ok(name)
}

fn valid_metadata(m: &[(String, String)]) -> Result<String, StoreError> {
    let mut map = serde_json::Map::new();
    for (k, v) in m {
        let k = k.trim();
        if k.is_empty() || k.chars().count() > 64 || v.chars().count() > 256 {
            return Err(StoreError::Invalid(
                "metadata keys are 1 to 64 characters, values at most 256".into(),
            ));
        }
        if map.insert(k.to_owned(), v.trim().into()).is_some() {
            return Err(StoreError::Invalid(format!(
                "metadata key `{k}` is repeated"
            )));
        }
    }
    if map.len() > 50 {
        return Err(StoreError::Invalid("at most 50 metadata entries".into()));
    }
    Ok(serde_json::Value::Object(map).to_string())
}

fn metadata_of(text: &str) -> Vec<(String, String)> {
    match serde_json::from_str::<serde_json::Value>(text) {
        Ok(serde_json::Value::Object(m)) => m
            .into_iter()
            .map(|(k, v)| (k, v.as_str().unwrap_or_default().to_owned()))
            .collect(),
        _ => Vec::new(),
    }
}

#[derive(FromRow)]
struct ProjectRow {
    id: i64,
    sid: String,
    org_id: i64,
    org_sid: String,
    org_name: String,
    name: String,
    description: Option<String>,
    metadata: String,
    enabled: bool,
    quota: Option<i64>,
    spent: i64,
    period: Option<String>,
    period_quota: Option<i64>,
    period_spent: i64,
    period_start: i64,
    rpm_limit: Option<i64>,
    tpm_limit: Option<i64>,
    api_keys: i64,
    created_at: i64,
}

impl ProjectRow {
    fn record(self, details: ProjectDetails) -> ProjectRecord {
        ProjectRecord {
            id: self.id,
            sid: self.sid,
            org_id: self.org_id,
            org_sid: self.org_sid,
            org_name: self.org_name,
            name: self.name,
            description: self.description,
            metadata: metadata_of(&self.metadata),
            enabled: self.enabled,
            quota: Quota {
                total: self.quota,
                spent: self.spent,
                period: self
                    .period
                    .as_deref()
                    .and_then(Period::from_name)
                    .zip(self.period_quota),
                period_spent: self.period_spent,
                period_start: self.period_start,
            },
            rpm_limit: rpm(self.rpm_limit),
            tpm_limit: tpm(self.tpm_limit),
            models: details.models,
            model_limits: details.model_limits,
            teams: details.teams,
            api_keys: self.api_keys,
            created_at: self.created_at,
        }
    }
}

fn rpm(value: Option<i64>) -> Option<u32> {
    value.map(|n| u32::try_from(n).unwrap_or(u32::MAX))
}

fn tpm(value: Option<i64>) -> Option<u64> {
    value.map(|n| u64::try_from(n).unwrap_or(u64::MAX))
}

fn stored_tpm(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

type ModelLimitRow = (i64, String, Option<i64>, Option<i64>);

#[derive(Default)]
struct ProjectDetails {
    models: Vec<String>,
    model_limits: Vec<ModelLimit>,
    teams: Vec<i64>,
}

fn assemble_details(
    models: Vec<(i64, String)>,
    limits: Vec<ModelLimitRow>,
) -> HashMap<i64, ProjectDetails> {
    let mut details: HashMap<i64, ProjectDetails> = HashMap::new();
    for (id, model) in models {
        details.entry(id).or_default().models.push(model);
    }
    for (id, model, requests, tokens) in limits {
        details
            .entry(id)
            .or_default()
            .model_limits
            .push(ModelLimit {
                model,
                rpm_limit: rpm(requests),
                tpm_limit: tpm(tokens),
            });
    }
    details
}

pub(crate) fn assemble_limits(
    rows: Vec<(i64, Option<i64>, Option<i64>)>,
    models: Vec<(i64, String)>,
    limits: Vec<ModelLimitRow>,
) -> Vec<ProjectLimits> {
    let mut details = assemble_details(models, limits);
    rows.into_iter()
        .map(|(id, requests, tokens)| {
            let details = details.remove(&id).unwrap_or_default();
            ProjectLimits {
                id,
                rpm_limit: rpm(requests),
                tpm_limit: tpm(tokens),
                models: details.models,
                model_limits: details.model_limits,
            }
        })
        .collect()
}

fn project_query<Db: Database>() -> QueryBuilder<Db> {
    QueryBuilder::new(
        "SELECT p.*, o.sid AS org_sid, o.name AS org_name,
                (SELECT count(*) FROM api_keys k WHERE k.project_id = p.id) AS api_keys
         FROM projects p JOIN organizations o ON o.id = p.org_id",
    )
}

pub(crate) fn project_details_query<Db: Database>(
    sql: &'static str,
    dialect: Dialect,
    ids: Option<&str>,
    order: &'static str,
) -> QueryBuilder<Db>
where
    for<'q> String: Encode<'q, Db> + Type<Db>,
{
    let mut query = QueryBuilder::new(sql);
    if let Some(ids) = ids {
        query.push(" WHERE project_id IN (");
        dialect.push_json_list(&mut query, ids.to_owned(), true);
        query.push(")");
    }
    query.push(order);
    query
}

macro_rules! load_models {
    ($db:ty, $conn:expr, $dialect:expr, $ids:expr) => {{
        let mut models = $crate::projects::project_details_query::<$db>(
            "SELECT project_id, model FROM project_models",
            $dialect,
            $ids,
            " ORDER BY project_id, model",
        );
        let mut limits = $crate::projects::project_details_query::<$db>(
            "SELECT project_id, model, rpm_limit, tpm_limit FROM project_model_limits",
            $dialect,
            $ids,
            " ORDER BY project_id, model",
        );
        let models = models.build_query_as().fetch_all($conn).await?;
        let limits = limits.build_query_as().fetch_all($conn).await?;
        (models, limits)
    }};
}
pub(crate) use load_models;

macro_rules! project_records {
    ($db:ty, $tx:ident, $dialect:ident, $rows:expr) => {{
        let rows: Vec<ProjectRow> = $rows;
        if rows.is_empty() {
            Vec::new()
        } else {
            let ids = serde_json::json!(rows.iter().map(|row| row.id).collect::<Vec<_>>()).to_string();
            let (models, limits) = load_models!($db, &mut *$tx, $dialect, Some(&ids));
            let mut details = assemble_details(models, limits);
            let mut teams = project_details_query::<$db>(
                "SELECT t.project_id, t.account_id FROM project_teams t JOIN users u ON u.id = t.account_id",
                $dialect, Some(&ids), " ORDER BY lower(u.name), t.account_id",
            );
            for (id, account) in teams.build_query_as().fetch_all(&mut *$tx).await? {
                details.entry(id).or_default().teams.push(account);
            }
            rows.into_iter().map(|row| {
                let project = details.remove(&row.id).unwrap_or_default();
                row.record(project)
            }).collect::<Vec<_>>()
        }
    }};
}

fn missing_project(id: i64) -> StoreError {
    StoreError::NotFound(format!("project {id}"))
}

fn duplicate_project(error: sqlx::Error, name: &str) -> StoreError {
    match &error {
        sqlx::Error::Database(db) if db.is_unique_violation() => {
            StoreError::Invalid(format!("this organization already has a project `{name}`"))
        }
        _ => error.into(),
    }
}

macro_rules! read_project {
    ($db:ty, $tx:ident, $dialect:ident, $id:ident) => {{
        let mut query = project_query::<$db>();
        query.push(" WHERE p.id = ").push_bind($id);
        let rows = query.build_query_as().fetch_all(&mut *$tx).await?;
        project_records!($db, $tx, $dialect, rows)
            .pop()
            .ok_or_else(|| missing_project($id))?
    }};
}

macro_rules! lock_project {
    ($db:ty, $tx:ident, $dialect:ident, $id:ident) => {{
        let mut lock = QueryBuilder::<$db>::new("SELECT id FROM projects WHERE id = ");
        lock.push_bind($id).push($dialect.for_update());
        lock.build_query_scalar::<i64>()
            .fetch_optional(&mut *$tx)
            .await?
            .ok_or_else(|| missing_project($id))?;
    }};
}

macro_rules! apply_project_update {
    ($db:ty, $tx:ident, $dialect:ident, $id:ident, $update:expr) => {{
        let settings: &ProjectUpdate = $update;
        let name = settings.name.as_deref().map(valid_name).transpose()?;
        let metadata = settings
            .metadata
            .as_deref()
            .map(valid_metadata)
            .transpose()?;
        if settings.quota.flatten().is_some_and(|limit| limit < 0)
            || settings
                .period
                .flatten()
                .is_some_and(|(_, limit)| limit < 0)
        {
            return Err(StoreError::Invalid("a budget cannot be negative".into()));
        }
        let mut query = QueryBuilder::<$db>::new("UPDATE projects SET ");
        let mut fields = query.separated(", ");
        fields.push("id = id");
        if let Some(name) = name {
            fields.push("name = ").push_bind_unseparated(name);
        }
        if let Some(description) = &settings.description {
            fields.push("description = ").push_bind_unseparated(
                description
                    .as_deref()
                    .map(str::trim)
                    .filter(|value| !value.is_empty()),
            );
        }
        if let Some(metadata) = metadata {
            fields.push("metadata = ").push_bind_unseparated(metadata);
        }
        if let Some(enabled) = settings.enabled {
            fields.push("enabled = ").push_bind_unseparated(enabled);
        }
        if let Some(quota) = settings.quota {
            fields.push("quota = ").push_bind_unseparated(quota);
        }
        if let Some(period) = settings.period {
            let name = period.map(|(period, _)| period.as_str());
            // MySQL evaluates assignments left to right. Compare with the
            // old period before replacing it.
            for (prefix, suffix) in [
                (
                    "period_spent = CASE WHEN period",
                    " THEN period_spent ELSE 0 END",
                ),
                (
                    "period_start = CASE WHEN period",
                    " THEN period_start ELSE 0 END",
                ),
            ] {
                fields
                    .push(prefix)
                    .push_unseparated($dialect.nullable_eq())
                    .push_bind_unseparated(name)
                    .push_unseparated(suffix);
            }
            fields.push("period = ").push_bind_unseparated(name);
            fields
                .push("period_quota = ")
                .push_bind_unseparated(period.map(|(_, limit)| limit));
        }
        if let Some(rpm) = settings.rpm_limit {
            fields
                .push("rpm_limit = ")
                .push_bind_unseparated(rpm.map(i64::from));
        }
        if let Some(tpm) = settings.tpm_limit {
            fields
                .push("tpm_limit = ")
                .push_bind_unseparated(tpm.map(stored_tpm));
        }
        query.push(" WHERE id = ").push_bind($id);
        query
            .build()
            .execute(&mut *$tx)
            .await
            .map_err(|error| duplicate_project(error, name.unwrap_or_default()))?;
        if let Some(models) = &settings.models {
            let mut clear =
                QueryBuilder::<$db>::new("DELETE FROM project_models WHERE project_id = ");
            clear.push_bind($id).build().execute(&mut *$tx).await?;
            let names: BTreeSet<_> = models
                .iter()
                .map(|m| m.trim())
                .filter(|m| !m.is_empty())
                .collect();
            for model in names {
                let mut insert =
                    QueryBuilder::<$db>::new("INSERT INTO project_models (project_id, model) ");
                insert.push_values(std::iter::once(model), |mut row, model| {
                    row.push_bind($id).push_bind(model);
                });
                insert.build().execute(&mut *$tx).await?;
            }
        }
        if let Some(limits) = &settings.model_limits {
            let mut clear =
                QueryBuilder::<$db>::new("DELETE FROM project_model_limits WHERE project_id = ");
            clear.push_bind($id).build().execute(&mut *$tx).await?;
            for limit in limits {
                let model = limit.model.trim();
                if model.is_empty() || (limit.rpm_limit.is_none() && limit.tpm_limit.is_none()) {
                    continue;
                }
                if limit.rpm_limit == Some(0) || limit.tpm_limit == Some(0) {
                    return Err(StoreError::Invalid(
                        "a per-minute limit must be at least 1".into(),
                    ));
                }
                let mut insert = QueryBuilder::<$db>::new(
                    "INSERT INTO project_model_limits (project_id, model, rpm_limit, tpm_limit) ",
                );
                insert.push_values(std::iter::once(model), |mut row, model| {
                    row.push_bind($id)
                        .push_bind(model)
                        .push_bind(limit.rpm_limit.map(i64::from))
                        .push_bind(limit.tpm_limit.map(stored_tpm));
                });
                insert
                    .build()
                    .execute(&mut *$tx)
                    .await
                    .map_err(|error| match &error {
                        sqlx::Error::Database(db) if db.is_unique_violation() => {
                            StoreError::Invalid(format!("model `{model}` has two limits"))
                        }
                        _ => error.into(),
                    })?;
            }
        }
    }};
}

macro_rules! insert_project {
    ($db:ty, $tx:ident, $dialect:ident, $org:ident, $name:expr, $update:expr) => {{
        let name = valid_name($name)?;
        let id: i64 = allocate_collaboration_id!($db, $tx, $dialect, "project");
        let mut insert = QueryBuilder::<$db>::new("INSERT INTO projects (id, org_id, name) ");
        insert.push_values(std::iter::once(name), |mut row, name| {
            row.push_bind(id).push_bind($org).push_bind(name);
        });
        insert
            .build()
            .execute(&mut *$tx)
            .await
            .map_err(|error| duplicate_project(error, name))?;
        apply_project_update!($db, $tx, $dialect, id, $update);
        id
    }};
}

macro_rules! insert_team {
    ($db:ty, $tx:ident, $id:ident, $team:ident) => {{
        let mut insert =
            QueryBuilder::<$db>::new("INSERT INTO project_teams (project_id, account_id) ");
        insert.push_values(std::iter::once(()), |mut row, ()| {
            row.push_bind($id).push_bind($team);
        });
        insert.build().execute(&mut *$tx).await?;
    }};
}

macro_rules! lookup_team_org {
    ($db:ty, $tx:ident, $dialect:ident, $team:ident, $lock:expr) => {{
        let mut query = QueryBuilder::<$db>::new("SELECT org_id FROM users WHERE id = ");
        query.push_bind($team);
        if $lock {
            query.push($dialect.for_update());
        }
        query
            .build_query_scalar::<Option<i64>>()
            .fetch_optional(&mut *$tx)
            .await?
    }};
}

impl Projects {
    pub(crate) fn new(pool: RepositoryPool) -> Self {
        Self { pool }
    }

    /// Projects of one organization, or all of them when the filter is absent.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn list(&self, org: Option<i64>) -> Result<Vec<ProjectRecord>, StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = read_tx!(conn, dialect);
            let mut query = project_query::<Db>();
            if let Some(org) = org {
                query.push(" WHERE p.org_id = ").push_bind(org);
            }
            query.push(" ORDER BY lower(o.name), lower(p.name), p.id");
            let rows = query.build_query_as().fetch_all(&mut *tx).await?;
            let projects = project_records!(Db, tx, dialect, rows);
            tx.commit().await?;
            Ok(projects)
        })
    }

    /// A project by ID.
    ///
    /// # Errors
    /// Fails if the project is missing or cannot be read.
    pub async fn get(&self, id: i64) -> Result<ProjectRecord, StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = read_tx!(conn, dialect);
            let project = read_project!(Db, tx, dialect, id);
            tx.commit().await?;
            Ok(project)
        })
    }

    /// Projects assigned to the team, ordered by name.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn of_team(&self, account: i64) -> Result<Vec<ProjectRecord>, StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = read_tx!(conn, dialect);
            let mut query = project_query::<Db>();
            query
                .push(" JOIN project_teams t ON t.project_id = p.id WHERE t.account_id = ")
                .push_bind(account)
                .push(" ORDER BY lower(p.name), p.id");
            let rows = query.build_query_as().fetch_all(&mut *tx).await?;
            let projects = project_records!(Db, tx, dialect, rows);
            tx.commit().await?;
            Ok(projects)
        })
    }

    /// Creates a project in the organization and applies its initial settings.
    ///
    /// # Errors
    /// Fails if the organization is missing, the name is taken, or the settings are invalid.
    pub async fn create(
        &self,
        org: i64,
        name: &str,
        update: &ProjectUpdate,
    ) -> Result<ProjectRecord, StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            lock_org!(Db, tx, dialect, org)
                .ok_or_else(|| StoreError::NotFound(format!("organization {org}")))?;
            let id = insert_project!(Db, tx, dialect, org, name, update);
            let project = read_project!(Db, tx, dialect, id);
            tx.commit().await?;
            Ok(project)
        })
    }

    /// Creates and assigns a project for a team owner, creating the team's
    /// organization in the same transaction when it has none.
    ///
    /// # Errors
    /// Fails if the caller no longer owns the team, cannot manage the organization,
    /// or the submitted names or settings are invalid.
    pub async fn create_for_team(
        &self,
        team: i64,
        identity: i64,
        org_name: Option<&str>,
        name: &str,
        update: &ProjectUpdate,
    ) -> Result<(ProjectRecord, bool), StoreError> {
        let missing_team = || StoreError::NotFound(format!("team {team}"));
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            let previous =
                lookup_team_org!(Db, tx, dialect, team, false).ok_or_else(missing_team)?;
            if let Some(org) = previous {
                lock_org!(Db, tx, dialect, org)
                    .ok_or_else(|| StoreError::NotFound(format!("organization {org}")))?;
            }
            let current = lookup_team_org!(Db, tx, dialect, team, true).ok_or_else(missing_team)?;
            if previous != current {
                return Err(StoreError::Invalid(
                    "team organization changed concurrently; retry".into(),
                ));
            }
            let mut owner = QueryBuilder::<Db>::new(
                "SELECT m.id FROM members m JOIN users u ON u.id = m.account_id
                 WHERE u.kind = 'team' AND u.enabled AND m.enabled AND m.role = 'owner' AND u.id = ",
            );
            owner
                .push_bind(team)
                .push(" AND m.identity_id = ")
                .push_bind(identity)
                .push(dialect.for_update());
            owner
                .build_query_scalar::<i64>()
                .fetch_optional(&mut *tx)
                .await?
                .ok_or_else(missing_team)?;
            let created = current.is_none();
            let org = if let Some(org) = current {
                let mut query = QueryBuilder::<Db>::new(
                    "SELECT EXISTS (SELECT 1 FROM effective_org_admins WHERE org_id = ",
                );
                query
                    .push_bind(org)
                    .push(" AND identity_id = ")
                    .push_bind(identity)
                    .push(")");
                if !query
                    .build_query_scalar::<bool>()
                    .fetch_one(&mut *tx)
                    .await?
                {
                    return Err(StoreError::NotFound(format!("organization {org}")));
                }
                org
            } else {
                let org_name = org_name
                    .ok_or_else(|| StoreError::Invalid("organization name is required".into()))?;
                let org_name = crate::orgs::valid_name(org_name)?;
                let remark = None::<&str>;
                let org = insert_org_in!(Db, tx, dialect, org_name, remark);
                let mut founding =
                    QueryBuilder::<Db>::new("UPDATE organizations SET founding_team_id = ");
                founding.push_bind(team).push(" WHERE id = ").push_bind(org);
                founding.build().execute(&mut *tx).await?;
                org
            };
            let id = insert_project!(Db, tx, dialect, org, name, update);
            if created {
                let mut assign = QueryBuilder::<Db>::new("UPDATE users SET org_id = ");
                assign.push_bind(org).push(" WHERE id = ").push_bind(team);
                assign.build().execute(&mut *tx).await?;
            }
            insert_team!(Db, tx, id, team);
            let project = read_project!(Db, tx, dialect, id);
            tx.commit().await?;
            Ok((project, created))
        })
    }

    /// Updates the project settings atomically.
    ///
    /// # Errors
    /// Fails if the project is missing, the name is taken, or the settings are invalid.
    pub async fn update(
        &self,
        id: i64,
        update: &ProjectUpdate,
    ) -> Result<ProjectRecord, StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            lock_project!(Db, tx, dialect, id);
            apply_project_update!(Db, tx, dialect, id, update);
            let project = read_project!(Db, tx, dialect, id);
            tx.commit().await?;
            Ok(project)
        })
    }

    /// Deletes a project without bound API keys.
    ///
    /// # Errors
    /// Fails if the project is missing or still has bound API keys.
    pub async fn delete(&self, id: i64) -> Result<(), StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            lock_project!(Db, tx, dialect, id);
            let mut query =
                QueryBuilder::<Db>::new("SELECT count(*) FROM api_keys WHERE project_id = ");
            query.push_bind(id);
            let keys: i64 = query.build_query_scalar().fetch_one(&mut *tx).await?;
            if keys > 0 {
                return Err(StoreError::Invalid(format!(
                    "this project has {keys} API keys; disable it instead, or delete them first"
                )));
            }
            let mut delete = QueryBuilder::<Db>::new("DELETE FROM projects WHERE id = ");
            delete.push_bind(id).build().execute(&mut *tx).await?;
            tx.commit().await?;
            Ok(())
        })
    }

    /// Assigns a project to a team of its organization.
    ///
    /// # Errors
    /// Fails if the project or account is missing, or the account belongs to another organization.
    pub async fn add_team(&self, id: i64, account: i64) -> Result<(), StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            let org = lookup_team_org!(Db, tx, dialect, account, true)
                .ok_or_else(|| StoreError::NotFound(format!("account {account}")))?;
            lock_project!(Db, tx, dialect, id);
            let mut query = QueryBuilder::<Db>::new(
                "SELECT p.org_id, o.name FROM projects p JOIN organizations o ON o.id = p.org_id WHERE p.id = ",
            );
            query.push_bind(id);
            let (org_id, org_name): (i64, String) =
                query.build_query_as().fetch_one(&mut *tx).await?;
            if org != Some(org_id) {
                return Err(StoreError::Invalid(format!(
                    "only teams of {org_name} can be given this project"
                )));
            }
            let mut existing = QueryBuilder::<Db>::new(
                "SELECT EXISTS (SELECT 1 FROM project_teams WHERE project_id = ",
            );
            existing
                .push_bind(id)
                .push(" AND account_id = ")
                .push_bind(account)
                .push(")");
            if !existing
                .build_query_scalar::<bool>()
                .fetch_one(&mut *tx)
                .await?
            {
                insert_team!(Db, tx, id, account);
            }
            tx.commit().await?;
            Ok(())
        })
    }

    /// Removes a team's assignment. Its keys retain the project for accounting.
    ///
    /// # Errors
    /// Fails if the team does not have the project or the change cannot be committed.
    pub async fn remove_team(&self, id: i64, account: i64) -> Result<(), StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            lookup_team_org!(Db, tx, dialect, account, true);
            let mut delete =
                QueryBuilder::<Db>::new("DELETE FROM project_teams WHERE project_id = ");
            delete
                .push_bind(id)
                .push(" AND account_id = ")
                .push_bind(account);
            if delete.build().execute(&mut *tx).await?.rows_affected() == 0 {
                return Err(StoreError::NotFound(
                    "this team does not have the project".into(),
                ));
            }
            tx.commit().await?;
            Ok(())
        })
    }

    /// Loads project limits from one snapshot for the relay.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn limits(&self) -> Result<Vec<ProjectLimits>, StoreError> {
        // Keep driver-specific query state out of the relay's reload future.
        Box::pin(async {
            with_db!(&self.pool, |Db, conn, dialect| {
                let mut tx = read_tx!(conn, dialect);
                let rows =
                    sqlx::query_as("SELECT id, rpm_limit, tpm_limit FROM projects ORDER BY id")
                        .fetch_all(&mut *tx)
                        .await?;
                let (models, limits) = load_models!(Db, &mut *tx, dialect, None);
                tx.commit().await?;
                Ok(assemble_limits(rows, models, limits))
            })
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::{NewOwner, SecretKey, Store};

    async fn store() -> Store {
        Store::in_memory(SecretKey::generate().unwrap().0)
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn accounts_organizations_and_projects_get_short_ids() {
        let s = store().await;
        let new = |u| NewOwner::New {
            username: u,
            display_name: None,
            password_hash: "h",
        };
        let acme = s.orgs().create("Acme", None, new("ada")).await.unwrap();
        let lab = s
            .orgs()
            .create_team(acme.id, "lab", new("lee"))
            .await
            .unwrap();
        let launch = s
            .projects()
            .create(acme.id, "launch", &ProjectUpdate::default())
            .await
            .unwrap();
        let short =
            |sid: &str, prefix: &str| sid.starts_with(prefix) && sid.len() == prefix.len() + 10;
        assert!(short(&acme.sid, "org_"), "{}", acme.sid);
        assert!(short(&launch.sid, "prj_"), "{}", launch.sid);
        assert_eq!(launch.org_sid, acme.sid);
        let accounts = s.billing().users().await.unwrap();
        assert!(
            accounts.iter().all(|u| short(&u.sid, "acc_")),
            "{accounts:?}"
        );
        let sids: std::collections::HashSet<_> = accounts.iter().map(|u| &u.sid).collect();
        assert_eq!(sids.len(), accounts.len(), "unique");
        assert!(accounts.iter().any(|u| u.id == lab));
    }

    #[tokio::test]
    async fn a_project_lives_in_an_organization_and_is_given_to_its_teams() {
        let s = store().await;
        let (o, p) = (s.orgs(), s.projects());
        let new = |u| NewOwner::New {
            username: u,
            display_name: None,
            password_hash: "h",
        };
        let acme = o.create("Acme", None, new("ada")).await.unwrap().id;
        let lab = o.create_team(acme, "lab", new("lee")).await.unwrap();
        let other = o.create("Beta", None, new("bob")).await.unwrap().id;
        let far = o.create_team(other, "far", new("fay")).await.unwrap();

        let launch = p
            .create(
                acme,
                "launch",
                &ProjectUpdate {
                    description: Some(Some("Q1".into())),
                    metadata: Some(vec![("cost_center".into(), "42".into())]),
                    quota: Some(Some(5_000_000)),
                    period: Some(Some((Period::Month, 1_000_000))),
                    models: Some(vec!["m1".into(), "m2".into()]),
                    model_limits: Some(vec![ModelLimit {
                        model: "m1".into(),
                        rpm_limit: Some(10),
                        tpm_limit: None,
                    }]),
                    ..ProjectUpdate::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(launch.org_name, "Acme");
        assert_eq!(launch.models, ["m1", "m2"]);
        assert_eq!(launch.model_limits[0].rpm_limit, Some(10));
        assert_eq!(
            launch.metadata,
            [("cost_center".to_owned(), "42".to_owned())]
        );
        assert!(
            p.create(acme, "Launch", &ProjectUpdate::default())
                .await
                .is_err(),
            "unique in org"
        );
        p.create(other, "launch", &ProjectUpdate::default())
            .await
            .unwrap();

        // Only the organization's teams.
        p.add_team(launch.id, lab).await.unwrap();
        assert!(p.add_team(launch.id, far).await.is_err());
        assert_eq!(p.get(launch.id).await.unwrap().teams, [lab]);
        assert_eq!(p.of_team(lab).await.unwrap().len(), 1);

        // A team leaving the organization leaves its projects.
        o.set_team_org(lab, None).await.unwrap();
        assert!(p.get(launch.id).await.unwrap().teams.is_empty());

        // Updates replace lists and keep the rest.
        let u = p
            .update(
                launch.id,
                &ProjectUpdate {
                    models: Some(vec![]),
                    enabled: Some(false),
                    ..ProjectUpdate::default()
                },
            )
            .await
            .unwrap();
        assert!(u.models.is_empty() && !u.enabled);
        assert_eq!(u.quota.total, Some(5_000_000));
        p.delete(launch.id).await.unwrap();
        assert!(p.get(launch.id).await.is_err());
    }
}
