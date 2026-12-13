//! Upstreams (upstream accounts), stored through [`Store`].
//!
//! One upstream is one upstream credential: its key, base URL, models and
//! settings, scheduled and cooled down as a unit (as litellm's
//! deployments and sub2api's accounts are). Several keys for the same
//! upstream are several upstreams; [`Store::create_many`] makes them in
//! one go. Upstreams made when an upstream could hold several keys are split
//! the first time the database is opened ([`Store::split_upstreams`]).
//!
//! [`Store::load`] returns a complete snapshot (upstreams, models, decrypted keys) that the
//! server swaps in atomically; administrative writes go through the other
//! methods and are followed by a reload.

use std::collections::HashMap;

use fastllm_protocol::relay::Protocol;
use fastllm_providers::Provider;
use sqlx::FromRow;

mod repository;

pub use repository::Upstreams;
pub(crate) use repository::select_upstream_rows;

use crate::crypto::hint;
use crate::db::Store;
use crate::error::StoreError;

/// An upstream to create or replace.
#[derive(Debug, Clone)]
pub struct NewUpstream {
    pub name: String,
    pub protocol: Protocol,
    pub provider: Provider,
    pub base_url: String,
    pub proxy: Option<String>,
    pub enabled: bool,
    /// Protocol-specific options as a JSON object.
    pub settings: serde_json::Map<String, serde_json::Value>,
    pub remark: Option<String>,
    /// `(client model, upstream model)`; `None` keeps the client name.
    pub models: Vec<(String, Option<String>)>,
    /// The plaintext upstream key, encrypted before it is stored. Required
    /// to create an upstream; on [`Store::update`], `None` keeps the current
    /// one.
    pub key: Option<String>,
}

/// An upstream as loaded for serving, with keys decrypted.
#[derive(Debug, Clone)]
pub struct UpstreamRecord {
    /// Local key: unique in this database, never reused.
    pub id: i64,
    /// Global identity: a UUID that never changes, used to recognise the
    /// upstream outside this gateway.
    pub uid: String,
    /// Short public id, `up_` and ten hex digits: what the console's
    /// links use. Set by the database on insert; never changes.
    pub sid: String,
    pub name: String,
    pub protocol: Protocol,
    pub provider: Provider,
    pub base_url: String,
    pub proxy: Option<String>,
    pub enabled: bool,
    /// Upstream cost multiplier in parts per million.
    pub cost_ratio_ppm: i64,
    pub settings: serde_json::Map<String, serde_json::Value>,
    pub remark: Option<String>,
    pub models: Vec<ModelRoute>,
    /// Its upstream key; `None` only for an upstream left without one,
    /// which cannot serve.
    pub key: Option<KeyRecord>,
    /// Unix seconds.
    pub created_at: i64,
    /// Unix seconds of the last change to the upstream's settings.
    pub updated_at: i64,
    /// The supplier it was synced from, or `None` for a local upstream.
    pub origin_supplier_id: Option<i64>,
    /// Unix seconds since when its supplier no longer gives it out.
    pub origin_gone_at: Option<i64>,
}

/// How a caller names an upstream: by local id, global uid, or name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpstreamRef {
    Id(i64),
    Uid(String),
    Name(String),
}

impl UpstreamRef {
    /// Reads a command-line argument: a number is an id, a UUID is a uid,
    /// anything else is a name. Use [`UpstreamRef::Name`] directly for a
    /// name that looks like a number or a UUID.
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

impl std::fmt::Display for UpstreamRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Id(id) => write!(f, "upstream {id}"),
            Self::Uid(uid) => write!(f, "upstream {uid}"),
            Self::Name(name) => write!(f, "upstream `{name}`"),
        }
    }
}

/// One model served by an upstream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelRoute {
    pub model: String,
    pub upstream_model: Option<String>,
}

/// An upstream's credential. Its id changes when the key is
/// replaced, so health tied to it (cooldowns, models it lacks) starts
/// afresh for a new key.
#[derive(Clone)]
pub struct KeyRecord {
    pub id: i64,
    pub secret: String,
    pub hint: String,
}

impl std::fmt::Debug for KeyRecord {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("KeyRecord")
            .field("id", &self.id)
            .field("hint", &self.hint)
            .finish_non_exhaustive()
    }
}

impl Store {
    /// Creates an upstream, or updates the one with the same name in place.
    /// Returns its id. An existing upstream keeps its id and uid, and its
    /// key keeps its id when the value is unchanged, so state tied to it
    /// (such as cooldowns) survives the edit.
    ///
    /// # Errors
    /// Fails on invalid input or a database error; nothing is written then.
    pub async fn upsert(&self, ch: &NewUpstream) -> Result<i64, StoreError> {
        self.upstreams().upsert(ch).await
    }

    /// Creates an upstream. Unlike [`upsert`](Self::upsert), a taken name is
    /// an error rather than an edit of the existing upstream.
    ///
    /// # Errors
    /// Fails on invalid input, a taken name, or a database error.
    pub async fn create(&self, ch: &NewUpstream) -> Result<i64, StoreError> {
        self.upstreams().create(ch).await
    }

    /// Creates one upstream per key in `keys`, otherwise alike: the first
    /// named `ch.name`, the others `<name>-2`, `<name>-3`, ... All or
    /// none: a taken name, a repeated or invalid key writes nothing.
    /// Returns their ids, in the order of `keys`. `ch.key` is ignored.
    ///
    /// # Errors
    /// Fails on invalid input, a taken name, or a database error.
    pub async fn create_many(
        &self,
        ch: &NewUpstream,
        keys: &[String],
    ) -> Result<Vec<i64>, StoreError> {
        self.upstreams().create_many(ch, keys).await
    }

    /// Replaces upstream `id`'s settings and models, and its key when
    /// `ch.key` is set (`None` keeps the current one: callers that never
    /// see key plaintext, like the admin UI, leave it out). The name may
    /// change: references are by id.
    ///
    /// # Errors
    /// Fails when the upstream does not exist, on invalid input (including
    /// an upstream with no key given none), or on a database error; nothing
    /// is written then.
    pub async fn update(&self, id: i64, ch: &NewUpstream) -> Result<(), StoreError> {
        self.upstreams().update(id, ch).await
    }

    /// Rewrites the hints stored as only a key's end (`…a1B2`, before the
    /// start was shown too) as [`hint`] makes them now. Runs when the
    /// database is opened; a key that does not decrypt keeps its hint.
    /// Returns how many it rewrote.
    pub(crate) async fn refresh_hints(&self) -> Result<usize, StoreError> {
        let rows: Vec<(i64, i64, Vec<u8>, String)> = sqlx::query_as(
            "SELECT id, upstream_id, secret, hint FROM upstream_keys WHERE hint LIKE '…%'",
        )
        .fetch_all(&self.pool)
        .await?;
        let mut done = 0;
        for (id, upstream, sealed, old) in rows {
            let Ok(secret) = self.key.open(&sealed, upstream) else {
                continue;
            };
            let new = hint(&secret);
            if new != old {
                sqlx::query("UPDATE upstream_keys SET hint = ? WHERE id = ?")
                    .bind(&new)
                    .bind(id)
                    .execute(&self.pool)
                    .await?;
                done += 1;
            }
        }
        Ok(done)
    }

    /// Splits every upstream holding several keys (made before an upstream
    /// had one) into one upstream per key, so each credential is scheduled
    /// and cooled down on its own. The first enabled key stays on the
    /// upstream; each other becomes a copy of it (models, groups with their
    /// places, tags, settings) named `<name>-2`, `<name>-3`, ..., enabled
    /// only if both the upstream and the key were. Each copy is recorded
    /// in the audit log. Then the database is made to refuse a second key
    /// on an upstream. Runs when the database is opened; does nothing once
    /// done. Returns how many upstreams it made.
    ///
    /// # Errors
    /// Fails on a database error, or a key that cannot be decrypted (a
    /// wrong master key); nothing is written then.
    pub(crate) async fn split_upstreams(&self) -> Result<usize, StoreError> {
        let crowded: Vec<i64> = sqlx::query_scalar(
            "SELECT upstream_id FROM upstream_keys GROUP BY upstream_id HAVING count(*) > 1
             ORDER BY upstream_id",
        )
        .fetch_all(&self.pool)
        .await?;
        let mut made = 0;
        let mut tx = self.pool.begin().await?;
        for upstream in crowded {
            let (name, enabled): (String, bool) =
                sqlx::query_as("SELECT name, enabled FROM upstreams WHERE id = ?")
                    .bind(upstream)
                    .fetch_one(&mut *tx)
                    .await?;
            // The first enabled key stays, so the upstream keeps serving.
            let keys: Vec<(i64, Vec<u8>, bool)> = sqlx::query_as(
                "SELECT id, secret, enabled FROM upstream_keys WHERE upstream_id = ?
                 ORDER BY enabled DESC, id",
            )
            .bind(upstream)
            .fetch_all(&mut *tx)
            .await?;
            let stays_enabled = keys[0].2;
            if !stays_enabled {
                sqlx::query("UPDATE upstreams SET enabled = 0 WHERE id = ?")
                    .bind(upstream)
                    .execute(&mut *tx)
                    .await?;
            }
            let mut n = 1;
            for (key_id, sealed, key_enabled) in keys.into_iter().skip(1) {
                let secret =
                    self.key
                        .open(&sealed, upstream)
                        .map_err(|source| StoreError::Secret {
                            upstream: name.clone(),
                            source,
                        })?;
                let copy = loop {
                    n += 1;
                    let candidate = numbered(&name, n);
                    let taken: Option<i64> =
                        sqlx::query_scalar("SELECT id FROM upstreams WHERE name = ?")
                            .bind(&candidate)
                            .fetch_optional(&mut *tx)
                            .await?;
                    if taken.is_none() {
                        break candidate;
                    }
                };
                let id: i64 = sqlx::query_scalar(
                    "INSERT INTO upstreams (uid, name, protocol, provider, base_url, proxy,
                                           enabled, settings, remark, cost_ratio_ppm)
                     SELECT ?, ?, protocol, provider, base_url, proxy, ?, settings, remark, cost_ratio_ppm
                     FROM upstreams WHERE id = ? RETURNING id",
                )
                .bind(uuid::Uuid::now_v7().to_string())
                .bind(&copy)
                .bind(enabled && key_enabled)
                .bind(upstream)
                .fetch_one(&mut *tx)
                .await?;
                for sql in [
                    "INSERT INTO upstream_models (upstream_id, model, upstream_model)
                     SELECT ?1, model, upstream_model FROM upstream_models WHERE upstream_id = ?2",
                    "INSERT INTO group_members (group_id, upstream_id, priority, weight)
                     SELECT group_id, ?1, priority, weight FROM group_members
                     WHERE upstream_id = ?2",
                    "INSERT INTO upstream_tags (upstream_id, key, value)
                     SELECT ?1, key, value FROM upstream_tags WHERE upstream_id = ?2",
                ] {
                    sqlx::query(sql)
                        .bind(id)
                        .bind(upstream)
                        .execute(&mut *tx)
                        .await?;
                }
                let resealed = self
                    .key
                    .seal(&secret, id)
                    .map_err(|source| StoreError::Secret {
                        upstream: copy.clone(),
                        source,
                    })?;
                sqlx::query("UPDATE upstream_keys SET upstream_id = ?, secret = ? WHERE id = ?")
                    .bind(id)
                    .bind(resealed)
                    .bind(key_id)
                    .execute(&mut *tx)
                    .await?;
                sqlx::query(
                    "INSERT INTO audit_log (created_at, actor, source, client, action,
                                            object_type, object_id, after)
                     VALUES (unixepoch() * 1000, 'cli', 'cli', 'one key per upstream',
                             'upstream.create', 'upstream', ?, json_object('name', ?, 'split_from', ?))",
                )
                .bind(id)
                .bind(&copy)
                .bind(&name)
                .execute(&mut *tx)
                .await?;
                made += 1;
            }
        }
        // From now on one row per upstream; a key's own on/off is the
        // upstream's.
        sqlx::query("UPDATE upstream_keys SET enabled = 1 WHERE enabled = 0")
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "CREATE UNIQUE INDEX IF NOT EXISTS upstream_keys_one_per_upstream
             ON upstream_keys (upstream_id)",
        )
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(made)
    }

    /// Enables or disables an upstream without touching anything else.
    ///
    /// # Errors
    /// Fails when the upstream does not exist.
    pub async fn set_enabled(&self, ch: &UpstreamRef, enabled: bool) -> Result<(), StoreError> {
        self.upstreams().set_enabled(ch, enabled).await
    }

    /// Sets one of upstream `id`'s settings to `value`, or removes it for
    /// `None`, leaving the rest. For state the gateway records about a
    /// upstream (what its upstream lists), not edits: `updated_at` stays.
    ///
    /// # Errors
    /// Fails when the upstream does not exist.
    pub async fn set_setting(
        &self,
        id: i64,
        name: &str,
        value: Option<&serde_json::Value>,
    ) -> Result<(), StoreError> {
        self.upstreams().set_setting(id, name, value).await
    }

    /// Reads the cost multiplier in parts per million.
    ///
    /// # Errors
    /// Fails if the upstream is missing or on a database error.
    pub async fn upstream_cost_ratio(&self, id: i64) -> Result<i64, StoreError> {
        self.upstreams().upstream_cost_ratio(id).await
    }

    /// Sets the cost multiplier without editing any other upstream configuration.
    ///
    /// # Errors
    /// Fails if the multiplier is negative, the upstream is missing or the write fails.
    pub async fn set_upstream_cost_ratio(&self, id: i64, ratio: i64) -> Result<(), StoreError> {
        self.upstreams().set_upstream_cost_ratio(id, ratio).await
    }

    /// Deletes an upstream with its models and keys.
    ///
    /// # Errors
    /// Fails when the upstream does not exist.
    pub async fn delete(&self, ch: &UpstreamRef) -> Result<(), StoreError> {
        self.upstreams().delete(ch).await
    }

    /// Loads every upstream with its models and decrypted keys, ordered by
    /// name. This is the snapshot the relay serves from.
    ///
    /// # Errors
    /// Fails on a database error, an unknown protocol, or a key that cannot
    /// be decrypted (usually a wrong master key).
    pub async fn load(&self) -> Result<Vec<UpstreamRecord>, StoreError> {
        self.upstreams().load().await
    }

    /// The upstreams with ids `ids`, loaded like [`Self::load`]; those that
    /// do not exist are left out.
    ///
    /// # Errors
    /// As [`Self::load`].
    pub async fn load_ids(&self, ids: &[i64]) -> Result<Vec<UpstreamRecord>, StoreError> {
        self.upstreams().load_ids(ids).await
    }
}

#[derive(FromRow)]
pub(crate) struct UpstreamRow {
    id: i64,
    uid: String,
    sid: String,
    name: String,
    protocol: String,
    provider: String,
    base_url: String,
    proxy: Option<String>,
    enabled: bool,
    settings: String,
    remark: Option<String>,
    created_at: i64,
    updated_at: i64,
    cost_ratio_ppm: i64,
    origin_supplier_id: Option<i64>,
    origin_gone_at: Option<i64>,
}

impl TryFrom<UpstreamRow> for UpstreamRecord {
    type Error = StoreError;

    fn try_from(row: UpstreamRow) -> Result<Self, Self::Error> {
        Ok(Self {
            id: row.id,
            uid: row.uid,
            sid: row.sid,
            name: row.name,
            protocol: Protocol::from_name(&row.protocol)
                .ok_or(StoreError::Protocol(row.protocol))?,
            provider: Provider::from_name(&row.provider)
                .ok_or(StoreError::Provider(row.provider))?,
            base_url: row.base_url,
            proxy: row.proxy,
            enabled: row.enabled,
            settings: serde_json::from_str(&row.settings).unwrap_or_default(),
            remark: row.remark,
            models: Vec::new(),
            key: None,
            created_at: row.created_at,
            updated_at: row.updated_at,
            cost_ratio_ppm: row.cost_ratio_ppm,
            origin_supplier_id: row.origin_supplier_id,
            origin_gone_at: row.origin_gone_at,
        })
    }
}

#[derive(FromRow)]
pub(crate) struct UpstreamKeyRow {
    id: i64,
    upstream_id: i64,
    secret: Vec<u8>,
    hint: String,
}

pub(crate) fn assemble_upstreams(
    rows: Vec<UpstreamRow>,
    models: Vec<(i64, String, Option<String>)>,
    keys: Vec<UpstreamKeyRow>,
    key: &crate::SecretKey,
) -> Result<Vec<UpstreamRecord>, StoreError> {
    let mut upstreams = rows
        .into_iter()
        .map(UpstreamRecord::try_from)
        .collect::<Result<Vec<_>, _>>()?;
    let positions: HashMap<_, _> = upstreams
        .iter()
        .enumerate()
        .map(|(index, upstream)| (upstream.id, index))
        .collect();
    for (id, model, upstream_model) in models {
        if let Some(&index) = positions.get(&id) {
            upstreams[index].models.push(ModelRoute {
                model,
                upstream_model,
            });
        }
    }
    for row in keys {
        if let Some(&index) = positions.get(&row.upstream_id) {
            let upstream = &mut upstreams[index];
            let secret =
                key.open(&row.secret, upstream.id)
                    .map_err(|source| StoreError::Secret {
                        upstream: upstream.name.clone(),
                        source,
                    })?;
            upstream.key = Some(KeyRecord {
                id: row.id,
                secret,
                hint: row.hint,
            });
        }
    }
    Ok(upstreams)
}

fn validate(ch: &NewUpstream) -> Result<(), StoreError> {
    validate_config(ch)?;
    if ch.key.is_none() {
        return Err(StoreError::Invalid(format!(
            "upstream `{}`: has no upstream key",
            ch.name
        )));
    }
    Ok(())
}

/// Everything but "has a key", which an update may keep from before.
pub(crate) fn validate_config(ch: &NewUpstream) -> Result<(), StoreError> {
    let bad = |m: String| Err(StoreError::Invalid(format!("upstream `{}`: {m}", ch.name)));
    if ch.name.trim().is_empty() {
        return Err(StoreError::Invalid("upstream name is empty".into()));
    }
    if !(ch.base_url.starts_with("http://") || ch.base_url.starts_with("https://")) {
        return bad("base_url must start with http:// or https://".into());
    }
    if ch.models.is_empty() {
        return bad("lists no models".into());
    }
    if !ch.provider.protocols().contains(&ch.protocol) {
        return bad(format!(
            "provider `{}` does not serve the `{}` protocol",
            ch.provider.as_str(),
            ch.protocol.as_str()
        ));
    }
    if let Some(k) = &ch.key {
        if k.trim().is_empty() {
            return bad("has an empty upstream key".into());
        }
        if let Err(e) = ch.provider.check(&ch.base_url, ch.protocol, k) {
            return bad(format!("key: {e}"));
        }
    }
    let mut seen = std::collections::HashSet::new();
    if let Some((m, _)) = ch.models.iter().find(|(m, _)| !seen.insert(m.as_str())) {
        return bad(format!("lists model `{m}` twice"));
    }
    Ok(())
}

/// The `n`th of a batch named `name`: `name` itself, then `name-2`, ...
fn numbered(name: &str, n: usize) -> String {
    let name = name.trim();
    if n <= 1 {
        name.to_owned()
    } else {
        format!("{name}-{n}")
    }
}

/// Turns a unique-name violation into a message the caller can show.
fn name_taken(e: sqlx::Error, name: &str) -> StoreError {
    match &e {
        sqlx::Error::Database(d) if d.is_unique_violation() => {
            StoreError::Invalid(format!("upstream `{name}` already exists"))
        }
        _ => e.into(),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::crypto::SecretKey;

    fn upstream(name: &str) -> NewUpstream {
        NewUpstream {
            name: name.into(),
            protocol: Protocol::OpenAiChat,
            provider: Provider::Generic,
            base_url: "https://api.example.com".into(),
            proxy: Some("socks5h://127.0.0.1:1080".into()),
            enabled: true,
            settings: serde_json::Map::new(),
            remark: Some("primary".into()),
            models: vec![
                ("gpt-4o".into(), Some("gpt-4o-2024-08-06".into())),
                ("gpt-4o-mini".into(), None),
            ],
            key: Some(format!("sk-{name}-1111")),
        }
    }

    async fn store() -> Store {
        Store::in_memory(SecretKey::generate().unwrap().0)
            .await
            .unwrap()
    }

    fn key(c: &UpstreamRecord) -> &KeyRecord {
        c.key.as_ref().unwrap()
    }

    #[tokio::test]
    async fn old_hints_get_the_start_of_the_key() {
        let s = store().await;
        s.upsert(&upstream("openai")).await.unwrap();
        sqlx::query("UPDATE upstream_keys SET hint = '…1111'")
            .execute(&s.pool)
            .await
            .unwrap();
        assert_eq!(s.refresh_hints().await.unwrap(), 1);
        assert_eq!(key(&s.load().await.unwrap()[0]).hint, "sk-…1111");
        assert_eq!(s.refresh_hints().await.unwrap(), 0, "once");
    }

    #[tokio::test]
    async fn every_upstream_gets_a_short_id_that_survives_updates() {
        let s = store().await;
        s.upsert(&upstream("a")).await.unwrap();
        s.create_many(&upstream("b"), &["k1".into(), "k2".into()])
            .await
            .unwrap();
        let before = s.load().await.unwrap();
        assert_eq!(before.len(), 3);
        for c in &before {
            assert!(c.sid.starts_with("up_") && c.sid.len() == 13, "{}", c.sid);
        }
        let sids: std::collections::HashSet<_> = before.iter().map(|c| &c.sid).collect();
        assert_eq!(sids.len(), 3, "unique");
        // Saving again (an upsert by name) keeps it.
        s.upsert(&upstream("a")).await.unwrap();
        let after = s.load().await.unwrap();
        let sid = |all: &[UpstreamRecord]| all.iter().find(|c| c.name == "a").unwrap().sid.clone();
        assert_eq!(sid(&after), sid(&before));
    }

    #[tokio::test]
    async fn upsert_and_load_round_trip() {
        let s = store().await;
        let id = s.upsert(&upstream("openai")).await.unwrap();
        let all = s.load().await.unwrap();
        assert_eq!(all.len(), 1);
        let c = &all[0];
        assert_eq!(
            (c.id, c.name.as_str(), c.protocol),
            (id, "openai", Protocol::OpenAiChat)
        );
        assert!(c.enabled);
        assert_eq!(c.provider, Provider::Generic);
        assert_eq!(
            c.models[0],
            ModelRoute {
                model: "gpt-4o".into(),
                upstream_model: Some("gpt-4o-2024-08-06".into())
            }
        );
        assert_eq!(c.models[1].upstream_model, None);
        assert_eq!(key(c).secret, "sk-openai-1111");
        assert_eq!(key(c).hint, "sk-…1111");
        assert!(
            !format!("{:?}", key(c)).contains("sk-openai"),
            "Debug hides the secret"
        );
    }

    #[tokio::test]
    async fn secrets_are_encrypted_at_rest() {
        let s = store().await;
        s.upsert(&upstream("openai")).await.unwrap();
        let raw: Vec<Vec<u8>> = sqlx::query_scalar("SELECT secret FROM upstream_keys")
            .fetch_all(&s.pool)
            .await
            .unwrap();
        assert_eq!(raw.len(), 1);
        assert!(!raw[0].windows(9).any(|w| w == b"sk-openai"));
    }

    #[tokio::test]
    async fn create_refuses_a_taken_name() {
        let s = store().await;
        s.create(&upstream("a")).await.unwrap();
        let err = s.create(&upstream("a")).await.unwrap_err();
        assert_eq!(err.to_string(), "upstream `a` already exists");
    }

    #[tokio::test]
    async fn many_keys_make_many_upstreams_or_none() {
        let s = store().await;
        let keys = ["sk-one".to_owned(), "sk-two".into(), "sk-three".into()];
        let ids = s.create_many(&upstream("pool"), &keys).await.unwrap();
        assert_eq!(ids.len(), 3);
        let all = s.load().await.unwrap();
        let named: Vec<(&str, &str)> = all
            .iter()
            .map(|c| (c.name.as_str(), key(c).secret.as_str()))
            .collect();
        assert_eq!(
            named,
            [
                ("pool", "sk-one"),
                ("pool-2", "sk-two"),
                ("pool-3", "sk-three")
            ]
        );
        assert!(all.iter().all(|c| c.models.len() == 2));

        // A taken name, a repeated key or an invalid one writes nothing.
        let err = s
            .create_many(&upstream("other"), &["sk-x".into(), "sk-x".into()])
            .await
            .unwrap_err();
        assert!(err.to_string().contains("twice"), "{err}");
        s.create(&upstream("next-2")).await.unwrap();
        let err = s
            .create_many(&upstream("next"), &["sk-a".into(), "sk-b".into()])
            .await
            .unwrap_err();
        assert_eq!(err.to_string(), "upstream `next-2` already exists");
        assert!(s.create_many(&upstream("none"), &[]).await.is_err());
        assert_eq!(s.load().await.unwrap().len(), 4, "pool x3 and next-2");
    }

    #[tokio::test]
    async fn update_keeps_the_key_unless_given_one() {
        let s = store().await;
        let id = s.create(&upstream("a")).await.unwrap();
        let before = s.load().await.unwrap().remove(0);

        let mut ch = upstream("renamed");
        ch.key = None;
        s.update(id, &ch).await.unwrap();
        let after = s.load().await.unwrap().remove(0);
        assert_eq!((after.id, after.uid.as_str()), (id, before.uid.as_str()));
        assert_eq!(after.name, "renamed");
        assert_eq!(key(&after).id, key(&before).id, "kept key keeps its id");

        // The same key again changes nothing; a new one replaces it.
        ch.key = Some("sk-a-1111".into());
        s.update(id, &ch).await.unwrap();
        assert_eq!(key(&s.load().await.unwrap()[0]).id, key(&before).id);
        ch.key = Some("sk-rotated-9999".into());
        s.update(id, &ch).await.unwrap();
        let rotated = s.load().await.unwrap().remove(0);
        assert_eq!(key(&rotated).secret, "sk-rotated-9999");
        assert!(key(&rotated).id > key(&before).id, "a new key, a new id");
    }

    #[tokio::test]
    async fn update_rejects_bad_input_and_writes_nothing() {
        let s = store().await;
        let a = s.create(&upstream("a")).await.unwrap();
        let b = s.create(&upstream("b")).await.unwrap();

        let err = s.update(a, &upstream("b")).await.unwrap_err();
        assert_eq!(err.to_string(), "upstream `b` already exists");
        let err = s.update(b + 100, &upstream("z")).await.unwrap_err();
        assert!(matches!(err, StoreError::NotFound(_)));
        let err = s
            .update(
                a,
                &NewUpstream {
                    key: Some("  ".into()),
                    ..upstream("a")
                },
            )
            .await
            .unwrap_err();
        assert!(err.to_string().contains("empty"), "{err}");

        let all = s.load().await.unwrap();
        assert_eq!(all[0].name, "a");
        assert_eq!(key(&all[0]).secret, "sk-a-1111");
    }

    #[tokio::test]
    async fn the_database_holds_one_key_per_upstream() {
        let s = store().await;
        let id = s.upsert(&upstream("a")).await.unwrap();
        let second = sqlx::query(
            "INSERT INTO upstream_keys (upstream_id, secret, hint) VALUES (?, x'00', 'h')",
        )
        .bind(id)
        .execute(&s.pool)
        .await;
        assert!(second.is_err(), "a second key is refused");
    }

    #[tokio::test]
    async fn upstreams_with_several_keys_are_split_into_one_each() {
        let s = store().await;
        let id = s.upsert(&upstream("pool")).await.unwrap();
        let g = s.groups().create("g", None).await.unwrap();
        s.groups()
            .add_upstream(
                &crate::GroupRef::Id(g),
                &UpstreamRef::Id(id),
                crate::Place {
                    priority: 7,
                    weight: 3,
                },
            )
            .await
            .unwrap();
        s.tags()
            .set(
                crate::Tagged::Upstream,
                id,
                [("region".into(), "us".into())],
            )
            .await
            .unwrap();
        // As a database from before: two more keys on the upstream, one
        // disabled, and an upstream already named `pool-2`.
        sqlx::query("DROP INDEX upstream_keys_one_per_upstream")
            .execute(&s.pool)
            .await
            .unwrap();
        for (secret, enabled) in [("sk-second", true), ("sk-off", false)] {
            sqlx::query("INSERT INTO upstream_keys (upstream_id, secret, hint, enabled) VALUES (?, ?, 'h', ?)")
                .bind(id)
                .bind(s.key.seal(secret, id).unwrap())
                .bind(enabled)
                .execute(&s.pool)
                .await
                .unwrap();
        }
        s.upsert(&upstream("pool-2")).await.unwrap();

        assert_eq!(s.split_upstreams().await.unwrap(), 2);
        assert_eq!(s.split_upstreams().await.unwrap(), 0, "once");
        let all = s.load().await.unwrap();
        let by = |n: &str| all.iter().find(|c| c.name == n).unwrap();
        assert_eq!(key(by("pool")).secret, "sk-pool-1111");
        assert_eq!(key(by("pool-3")).secret, "sk-second");
        assert_eq!(key(by("pool-4")).secret, "sk-off");
        assert!(by("pool-3").enabled);
        assert!(!by("pool-4").enabled, "a disabled key: a disabled upstream");
        let copy = by("pool-3");
        assert_eq!(copy.models, by("pool").models);
        assert_ne!(copy.uid, by("pool").uid);
        let members = s.groups().memberships().await.unwrap();
        assert_eq!(
            members[&copy.id],
            [(
                g,
                crate::Place {
                    priority: 7,
                    weight: 3
                }
            )]
        );
        let tags = s.tags().all(crate::Tagged::Upstream).await.unwrap();
        assert_eq!(tags[&copy.id].len(), 1);
        let audited: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM audit_log WHERE action = 'upstream.create' AND client = 'one key per upstream'",
        )
        .fetch_one(&s.pool)
        .await
        .unwrap();
        assert_eq!(audited, 2);
    }

    #[test]
    fn upstream_refs_parse() {
        assert_eq!(UpstreamRef::parse("7"), UpstreamRef::Id(7));
        assert_eq!(
            UpstreamRef::parse("0198A2C1-0000-7000-8000-000000000000"),
            UpstreamRef::Uid("0198a2c1-0000-7000-8000-000000000000".into())
        );
        assert_eq!(
            UpstreamRef::parse(" openai "),
            UpstreamRef::Name("openai".into())
        );
    }

    #[tokio::test]
    async fn refer_by_id_uid_or_name() {
        let s = store().await;
        let id = s.upsert(&upstream("a")).await.unwrap();
        let uid = s.load().await.unwrap()[0].uid.clone();
        s.set_enabled(&UpstreamRef::Id(id), false).await.unwrap();
        assert!(!s.load().await.unwrap()[0].enabled);
        s.set_enabled(&UpstreamRef::Uid(uid.clone()), true)
            .await
            .unwrap();
        assert!(s.load().await.unwrap()[0].enabled);
        let err = s.delete(&UpstreamRef::Id(id + 100)).await.unwrap_err();
        assert_eq!(err.to_string(), format!("upstream {} not found", id + 100));
        s.delete(&UpstreamRef::Uid(uid)).await.unwrap();
        assert!(s.load().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn uids_are_v7_and_survive_updates() {
        let s = store().await;
        s.upsert(&upstream("a")).await.unwrap();
        s.upsert(&upstream("b")).await.unwrap();
        let before = s.load().await.unwrap();
        let uid_a = before[0].uid.clone();
        let parsed = uuid::Uuid::parse_str(&uid_a).unwrap();
        assert_eq!(parsed.get_version_num(), 7);
        assert_ne!(uid_a, before[1].uid);

        let mut ch = upstream("a");
        ch.remark = Some("edited".into());
        s.upsert(&ch).await.unwrap();
        assert_eq!(s.load().await.unwrap()[0].uid, uid_a, "edit keeps the uid");
    }

    #[tokio::test]
    async fn ids_are_never_reused() {
        let s = store().await;
        s.upsert(&upstream("a")).await.unwrap();
        let last = s.upsert(&upstream("b")).await.unwrap();
        let key_before = key(&s.load().await.unwrap()[1]).id;
        s.delete(&UpstreamRef::Name("b".into())).await.unwrap();
        let next = s.upsert(&upstream("c")).await.unwrap();
        assert!(
            next > last,
            "deleted upstream id {last} was handed out again"
        );
        assert!(
            key(&s.load().await.unwrap()[1]).id > key_before,
            "deleted key ids were reused"
        );

        let t = s.api_keys();
        let a = t.create_for_test("a", None).await.unwrap().record.id;
        t.delete(a).await.unwrap();
        assert!(t.create_for_test("b", None).await.unwrap().record.id > a);
    }

    #[tokio::test]
    async fn an_unchanged_key_keeps_its_id() {
        let s = store().await;
        s.upsert(&upstream("a")).await.unwrap();
        let first = key(&s.load().await.unwrap()[0]).clone();
        s.upsert(&upstream("a")).await.unwrap();
        assert_eq!(key(&s.load().await.unwrap()[0]).id, first.id);
        let mut ch = upstream("a");
        ch.key = Some("sk-new-3333".into());
        s.upsert(&ch).await.unwrap();
        let after = key(&s.load().await.unwrap()[0]).clone();
        assert_eq!(after.secret, "sk-new-3333");
        assert!(after.id > first.id);
    }

    #[tokio::test]
    async fn identity_mapping_is_stored_as_null() {
        let s = store().await;
        let mut ch = upstream("openai");
        ch.models = vec![("gpt-4o".into(), Some("gpt-4o".into()))];
        s.upsert(&ch).await.unwrap();
        assert_eq!(s.load().await.unwrap()[0].models[0].upstream_model, None);
    }

    #[tokio::test]
    async fn provider_is_stored() {
        let s = store().await;
        s.upsert(&NewUpstream {
            protocol: Protocol::Anthropic,
            provider: Provider::DeepSeek,
            ..upstream("ds")
        })
        .await
        .unwrap();
        assert_eq!(s.load().await.unwrap()[0].provider, Provider::DeepSeek);
    }

    #[tokio::test]
    async fn invalid_input_writes_nothing() {
        let s = store().await;
        for (what, ch) in [
            (
                "no models",
                NewUpstream {
                    models: vec![],
                    ..upstream("a")
                },
            ),
            (
                "no key",
                NewUpstream {
                    key: None,
                    ..upstream("a")
                },
            ),
            (
                "blank key",
                NewUpstream {
                    key: Some("  ".into()),
                    ..upstream("a")
                },
            ),
            (
                "bad url",
                NewUpstream {
                    base_url: "ftp://x".into(),
                    ..upstream("a")
                },
            ),
            (
                "provider without the protocol",
                NewUpstream {
                    protocol: Protocol::Gemini,
                    provider: Provider::DeepSeek,
                    ..upstream("a")
                },
            ),
            (
                "dup model",
                NewUpstream {
                    models: vec![("m".into(), None), ("m".into(), None)],
                    ..upstream("a")
                },
            ),
        ] {
            assert!(
                matches!(s.upsert(&ch).await, Err(StoreError::Invalid(_))),
                "{what}"
            );
        }
        assert!(s.load().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn database_constraints_back_up_validation() {
        let s = store().await;
        let err = sqlx::query(
            "INSERT INTO upstreams (name, protocol, base_url) VALUES ('x', 'grpc', 'https://a')",
        )
        .execute(&s.pool)
        .await;
        assert!(err.is_err(), "CHECK rejects unknown protocol");
        let err = sqlx::query("INSERT INTO upstreams (name, protocol, base_url, settings) VALUES ('y', 'gemini', 'https://a', '[1]')")
            .execute(&s.pool)
            .await;
        assert!(err.is_err(), "settings must be a JSON object");
    }

    #[tokio::test]
    async fn delete_cascades_and_toggle() {
        let s = store().await;
        s.upsert(&upstream("a")).await.unwrap();
        s.upsert(&upstream("b")).await.unwrap();
        s.set_enabled(&UpstreamRef::Name("a".into()), false)
            .await
            .unwrap();
        assert!(!s.load().await.unwrap()[0].enabled);
        s.delete(&UpstreamRef::Name("a".into())).await.unwrap();
        let left: i64 = sqlx::query_scalar("SELECT count(*) FROM upstream_keys")
            .fetch_one(&s.pool)
            .await
            .unwrap();
        assert_eq!(left, 1, "only b's key remains");
        assert!(matches!(
            s.delete(&UpstreamRef::Name("a".into())).await,
            Err(StoreError::NotFound(_))
        ));
        assert!(matches!(
            s.set_enabled(&UpstreamRef::Name("zzz".into()), true).await,
            Err(StoreError::NotFound(_))
        ));
    }

    #[tokio::test]
    async fn wrong_master_key_is_reported_per_upstream() {
        let dir = std::env::temp_dir().join(format!("fastllm-store-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("wrong-key.db");
        let _ = std::fs::remove_file(&path);
        let s = Store::open(&path, SecretKey::generate().unwrap().0)
            .await
            .unwrap();
        s.upsert(&upstream("openai")).await.unwrap();
        drop(s);
        let s = Store::open(&path, SecretKey::generate().unwrap().0)
            .await
            .unwrap();
        let err = s.load().await.unwrap_err();
        assert!(
            matches!(&err, StoreError::Secret { upstream, .. } if upstream == "openai"),
            "{err}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
