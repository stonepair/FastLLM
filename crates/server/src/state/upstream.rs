//! The routing snapshot: upstreams with their parsed key and HTTP client,
//! and the [`Routes`] table built from them. An upstream is one upstream
//! credential, scheduled and cooled down as a unit.

use std::collections::HashMap;
use std::sync::Arc;

use anyhow::{Context, Result};
use fastllm_core::schedule::{Place, Schedulable};
use fastllm_protocol::relay::Protocol;
use fastllm_providers::Provider;
use fastllm_providers::upstream::Credential;
use fastllm_store::UpstreamRecord;

use crate::config::Settings;
use crate::relay::upstream_auth::{Target, TokenCache};

/// One upstream credential, parsed for the upstream's provider. Debug
/// never shows the secret.
pub(crate) struct Key {
    /// Database id: the identity cooldown state is tracked under.
    pub(crate) id: i64,
    cred: Credential,
    /// The key's OAuth token, for a service account.
    tokens: TokenCache,
}

impl std::fmt::Debug for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Key")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

/// One enabled upstream, ready to serve requests.
#[derive(Debug)]
pub(crate) struct Upstream {
    /// Database id: the identity in-flight counts are tracked under.
    pub(crate) id: i64,
    pub(crate) name: Arc<str>,
    pub(crate) cost_ratio_ppm: i64,
    /// The protocol the upstream speaks natively.
    pub(crate) protocol: Protocol,
    pub(crate) base_url: String,
    /// Vendor rules applied to converted requests.
    pub(crate) provider: Provider,
    /// Accepts requests converted from another protocol. Read from the
    /// upstream's `settings.allow_conversion` (default true).
    allow_conversion: bool,
    /// The upstream key.
    pub(crate) key: Key,
    /// Client-facing name -> upstream name, for mapped models only.
    model_map: HashMap<String, String>,
    /// The models it serves, client names: its test model first (see
    /// `settings.test_model`), then the others in the upstream's order.
    /// Delisted ones included: an admin may still test them.
    pub(crate) models: Box<[String]>,
    /// Models (client names) the upstream's listing no longer has (see
    /// [`fastllm_core::listing`]): not routed to this upstream.
    pub(crate) delisted: std::collections::HashSet<String>,
    /// One client per upstream: its own connection pool and outbound proxy.
    pub(crate) client: reqwest::Client,
    /// Groups the upstream belongs to, ascending by id, each with the
    /// upstream's place in its order.
    groups: Box<[(i64, Place)]>,
    /// For models with their own order in one of its groups: its place
    /// in each group for that model (the group's own where the model
    /// follows the group; [`UNORDERED`] where it has no place yet).
    model_places: HashMap<String, Box<[(i64, Place)]>>,
    /// Their ids alone, ascending: for billing.
    group_ids: Box<[i64]>,
    /// See [`Settings::first_byte_timeout`]; an upstream's
    /// `settings.first_byte_timeout_secs` overrides it.
    pub(crate) first_byte_timeout: std::time::Duration,
    /// Most requests in flight at once, from `settings.max_concurrency`;
    /// `None` for no limit. A full upstream is passed over like a cooling
    /// one, not queued for.
    pub(crate) max_concurrency: Option<u32>,
    /// Most sessions served at once, from `settings.max_sessions`; `None`
    /// for no limit. See [`fastllm_core::affinity`].
    pub(crate) max_sessions: Option<usize>,
}

impl Upstream {
    pub(crate) fn deepseek_native_conversation(&self) -> bool {
        self.provider == Provider::DeepSeek
            && fastllm_providers::upstream::deepseek_official_base(&self.base_url)
            && matches!(
                self.protocol,
                Protocol::OpenAiChat | Protocol::OpenAiResponses | Protocol::Anthropic
            )
    }

    fn moonshot_native_conversation(&self) -> bool {
        self.provider == Provider::Generic
            && fastllm_providers::upstream::moonshot_official_root(&self.base_url).is_some()
            && matches!(
                self.protocol,
                Protocol::OpenAiChat | Protocol::OpenAiResponses | Protocol::Anthropic
            )
    }

    pub(crate) fn moonshot_search(&self, model: &str) -> bool {
        self.allow_conversion
            && self.moonshot_native_conversation()
            && matches!(
                self.upstream_model(model),
                "kimi-k3" | "kimi-k3.1-pro" | "kimi-k3.1-pro-highspeed"
            )
    }

    pub(crate) fn official_conversation(
        &self,
    ) -> Option<fastllm_providers::upstream::OfficialConversation<'_>> {
        if self.provider != Provider::Generic
            || !matches!(
                self.protocol,
                Protocol::OpenAiChat | Protocol::OpenAiResponses | Protocol::Anthropic
            )
        {
            return None;
        }
        fastllm_providers::upstream::official_conversation(&self.base_url)
    }

    pub(crate) fn wire_for(&self, client: Protocol, configured: Protocol) -> Protocol {
        let native = (self.moonshot_native_conversation() || self.deepseek_native_conversation())
            && matches!(
                client,
                Protocol::OpenAiChat | Protocol::OpenAiResponses | Protocol::Anthropic
            );
        let official = self
            .official_conversation()
            .is_some_and(|site| site.supports(client));
        if self.allow_conversion && (native || official) {
            client
        } else {
            configured
        }
    }

    /// The upstream `rec` describes, or `None` when it cannot serve: it has
    /// no key, or one its provider cannot use (logged).
    fn new(
        rec: UpstreamRecord,
        groups: &[(i64, Place)],
        orders: &ModelOrders,
        clients: &mut Clients<'_>,
    ) -> Result<Option<Self>> {
        let settings = clients.settings;
        let rec_id = rec.id;
        let served: Vec<&str> = rec.models.iter().map(|m| m.model.as_str()).collect();
        let model_places = orders.places_of(rec_id, groups, &served);
        let Some(k) = &rec.key else {
            tracing::warn!(upstream = %rec.name, "upstream has no upstream key; skipped");
            return Ok(None);
        };
        let delisted = fastllm_core::listing::Listing::of(&rec.settings)
            .delisted(rec.models.iter().map(|m| {
                (
                    m.model.as_str(),
                    m.upstream_model.as_deref().unwrap_or(&m.model),
                )
            }))
            .into_iter()
            .collect();
        let key = match rec.provider.credential(&k.secret) {
            Ok(cred) => Key {
                id: k.id,
                cred,
                tokens: TokenCache::default(),
            },
            Err(e) => {
                tracing::warn!(upstream = %rec.name, key = k.id, error = %e, "upstream key cannot be used; upstream skipped");
                return Ok(None);
            }
        };
        let client = clients
            .get(rec.proxy.as_deref())
            .with_context(|| format!("upstream `{}`", rec.name))?;
        Ok(Some(Self {
            id: rec.id,
            protocol: rec.protocol,
            name: rec.name.as_str().into(),
            cost_ratio_ppm: rec.cost_ratio_ppm,
            base_url: rec.base_url,
            provider: rec.provider,
            allow_conversion: rec
                .settings
                .get("allow_conversion")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(true),
            key,
            delisted,
            models: {
                let test = rec
                    .settings
                    .get("test_model")
                    .and_then(serde_json::Value::as_str);
                let mut ms: Vec<String> = rec.models.iter().map(|m| m.model.clone()).collect();
                if let Some(i) = ms.iter().position(|m| Some(m.as_str()) == test) {
                    let m = ms.remove(i);
                    ms.insert(0, m);
                }
                ms.into()
            },
            model_map: rec
                .models
                .into_iter()
                .filter_map(|m| m.upstream_model.map(|u| (m.model, u)))
                .collect(),
            max_concurrency: rec
                .settings
                .get("max_concurrency")
                .and_then(serde_json::Value::as_u64)
                .filter(|n| *n > 0)
                .map(|n| u32::try_from(n).unwrap_or(u32::MAX)),
            max_sessions: rec
                .settings
                .get("max_sessions")
                .and_then(serde_json::Value::as_u64)
                .filter(|n| *n > 0)
                .map(|n| usize::try_from(n).unwrap_or(usize::MAX)),
            first_byte_timeout: rec
                .settings
                .get("first_byte_timeout_secs")
                .and_then(serde_json::Value::as_u64)
                .map_or(settings.first_byte_timeout, std::time::Duration::from_secs),
            client,
            model_places,
            group_ids: groups.iter().map(|(g, _)| *g).collect(),
            groups: groups.into(),
        }))
    }

    /// `rec` on its own, outside the routing table: for testing an upstream
    /// that is disabled (or not loaded yet). `None` when it has no usable
    /// key.
    ///
    /// # Errors
    /// Fails on an invalid proxy URL.
    pub(crate) fn standalone(rec: UpstreamRecord, settings: &Settings) -> Result<Option<Self>> {
        Self::new(
            rec,
            &[],
            &ModelOrders::default(),
            &mut Clients::new(settings),
        )
    }

    /// A test target from the new-upstream form. It never enters the
    /// routing table and has no stored identity or key health.
    pub(crate) fn draft(
        settings: &Settings,
        protocol: Protocol,
        provider: Provider,
        base_url: String,
        secret: &str,
        proxy: Option<&str>,
    ) -> Result<Self> {
        let key = Key {
            id: 0,
            cred: provider.credential(secret)?,
            tokens: TokenCache::default(),
        };
        Ok(Self {
            id: 0,
            name: "Unsaved upstream".into(),
            cost_ratio_ppm: 0,
            protocol,
            base_url,
            provider,
            allow_conversion: false,
            key,
            model_map: HashMap::new(),
            models: Box::default(),
            delisted: Default::default(),
            client: upstream_client(settings, proxy)?,
            groups: Box::default(),
            model_places: HashMap::new(),
            group_ids: Box::default(),
            first_byte_timeout: settings.first_byte_timeout,
            max_concurrency: None,
            max_sessions: None,
        })
    }

    /// Database identity, absent for a draft test target.
    pub(crate) fn stored_id(&self) -> Option<i64> {
        (self.id != 0).then_some(self.id)
    }

    /// Ids of the groups the upstream belongs to, ascending.
    pub(crate) fn groups(&self) -> &[i64] {
        &self.group_ids
    }

    /// Upstream name for a client-facing model.
    pub(crate) fn upstream_model<'a>(&'a self, model: &'a str) -> &'a str {
        self.model_map.get(model).map_or(model, String::as_str)
    }

    /// How a request over `protocol` with `key` authenticates.
    pub(crate) fn target<'a>(
        &'a self,
        protocol: Protocol,
        key: &'a Key,
        shared_tokens: Option<&'a crate::relay::oauth_cache::SharedOAuthTokens>,
    ) -> Target<'a> {
        Target {
            client: &self.client,
            provider: self.provider,
            base_url: &self.base_url,
            protocol,
            cred: &key.cred,
            tokens: &key.tokens,
            shared_tokens,
        }
    }

    /// The URL of a request for `model` over `protocol` with `key`.
    pub(crate) fn url(
        &self,
        protocol: Protocol,
        model: &str,
        stream: bool,
        key: &Key,
    ) -> Result<String, crate::error::UpstreamError> {
        self.provider
            .url(&self.base_url, protocol, model, stream, &key.cred)
            .map_err(|e| crate::error::UpstreamError::new(crate::error::UpstreamFailure::Config, e))
    }
}

/// HTTP clients for one snapshot, one per proxy: building a client loads
/// the TLS roots, milliseconds each, so a snapshot of thousands of
/// upstreams shares them. A client is a handle on a shared pool, which
/// keeps connections per host.
pub(crate) struct Clients<'a> {
    settings: &'a Settings,
    by_proxy: HashMap<Option<String>, reqwest::Client>,
}

impl<'a> Clients<'a> {
    pub(crate) fn new(settings: &'a Settings) -> Self {
        Self {
            settings,
            by_proxy: HashMap::new(),
        }
    }

    fn get(&mut self, proxy: Option<&str>) -> Result<reqwest::Client> {
        let proxy = proxy.map(str::trim).filter(|p| !p.is_empty());
        if let Some(c) = self.by_proxy.get(&proxy.map(str::to_owned)) {
            return Ok(c.clone());
        }
        let c = upstream_client(self.settings, proxy)?;
        self.by_proxy.insert(proxy.map(str::to_owned), c.clone());
        Ok(c)
    }
}

fn upstream_client(settings: &Settings, proxy: Option<&str>) -> Result<reqwest::Client> {
    let mut builder = reqwest::Client::builder()
        .connect_timeout(settings.connect_timeout)
        .read_timeout(settings.read_timeout)
        .pool_idle_timeout(std::time::Duration::from_secs(90))
        .tcp_nodelay(true)
        // Relay bodies arrive uncompressed so usage can be read in place.
        .no_gzip()
        .no_brotli()
        .no_zstd()
        .no_deflate();
    if let Some(proxy) = proxy {
        builder = builder.proxy(reqwest::Proxy::all(proxy).context("invalid proxy")?);
    }
    builder.build().context("building HTTP client")
}

impl Schedulable for Upstream {
    fn id(&self) -> i64 {
        self.id
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn key_id(&self) -> i64 {
        self.key.id
    }
}

impl fastllm_core::routing::Routable for Upstream {
    fn groups(&self) -> &[(i64, Place)] {
        &self.groups
    }

    fn places(&self, model: &str) -> std::borrow::Cow<'_, [(i64, Place)]> {
        std::borrow::Cow::Borrowed(self.model_places.get(model).unwrap_or(&self.groups))
    }

    fn allows_conversion(&self) -> bool {
        self.allow_conversion
    }
}

pub(crate) use fastllm_core::routing::Access;
use fastllm_core::routing::UNORDERED;

/// Where upstreams sit in their groups: their place in each group's order,
/// the orders models have of their own, and the models groups withhold.
#[derive(Debug, Default)]
pub(crate) struct Placement {
    /// Upstream id -> its groups, each with its place.
    pub(crate) memberships: HashMap<i64, Vec<(i64, Place)>>,
    pub(crate) orders: ModelOrders,
}

/// The models with their own order, by (group, model): each ordered
/// upstream's place; and the (group, model) pairs a group withholds.
#[derive(Debug, Default)]
pub(crate) struct ModelOrders {
    orders: HashMap<(i64, String), HashMap<i64, Place>>,
    /// A group withholding a model is left out of every upstream's places
    /// for it: its API keys reach the model only through other groups.
    pub(crate) withheld: std::collections::HashSet<(i64, String)>,
}

impl ModelOrders {
    pub(crate) fn new(orders: Vec<fastllm_store::ModelOrder>) -> Self {
        Self {
            withheld: std::collections::HashSet::new(),
            orders: orders
                .into_iter()
                .map(|o| {
                    let places = o.upstreams.iter().map(|m| (m.upstream, m.place)).collect();
                    ((o.group, o.model), places)
                })
                .collect(),
        }
    }

    /// For upstream `id` in `groups`, serving `models`: its places for each
    /// served model with its own order in one of those groups, or that one
    /// of them withholds (that group then left out). Only such models are
    /// listed; the others follow the groups' orders.
    fn places_of(
        &self,
        id: i64,
        groups: &[(i64, Place)],
        models: &[&str],
    ) -> HashMap<String, Box<[(i64, Place)]>> {
        let mut out = HashMap::new();
        for m in models {
            let key = |g: i64| (g, (*m).to_owned());
            if !groups.iter().any(|(g, _)| {
                self.orders.contains_key(&key(*g)) || self.withheld.contains(&key(*g))
            }) {
                continue;
            }
            let places = groups
                .iter()
                .filter(|(g, _)| !self.withheld.contains(&key(*g)))
                .map(|&(g, default)| {
                    let place = match self.orders.get(&key(g)) {
                        None => default,
                        Some(order) => order.get(&id).copied().unwrap_or(UNORDERED),
                    };
                    (g, place)
                })
                .collect();
            out.insert((*m).to_owned(), places);
        }
        out
    }
}

/// Immutable routing snapshot: the routing table over the upstreams built
/// from the database (see [`fastllm_core::routing`]).
#[derive(Debug, Default)]
pub(crate) struct Routes {
    pub(super) table: fastllm_core::routing::Table<Upstream>,
    /// The same, for models delisted upstream: never routed, but looked
    /// up to tell a caller why a model it could otherwise use is refused.
    pub(super) delisted: fastllm_core::routing::Table<Upstream>,
    /// Every serving upstream, each once: also those whose every model is
    /// delisted, which are in no routing table.
    pub(super) all: Vec<Arc<Upstream>>,
    /// Upstreams serving.
    pub(super) upstreams: usize,
    /// Upstreams in the database, serving or not.
    pub(super) configured: usize,
}

impl Routes {
    pub(crate) fn from_snapshot(
        snapshot: fastllm_store::RoutingSnapshot,
        settings: &Settings,
    ) -> Result<Self> {
        let mut orders = ModelOrders::new(snapshot.model_orders);
        orders.withheld = snapshot.disabled_models.into_iter().collect();
        let placement = Placement {
            memberships: snapshot.memberships,
            orders,
        };
        Self::build(snapshot.upstreams, &placement, settings)
    }

    /// Builds a snapshot from database records. Disabled upstreams and
    /// upstreams without a usable key are skipped. `placement` says where
    /// each upstream sits in its groups.
    pub(crate) fn build(
        records: Vec<UpstreamRecord>,
        placement: &Placement,
        settings: &Settings,
    ) -> Result<Self> {
        let mut grouped: HashMap<(Protocol, String), Vec<Arc<Upstream>>> = HashMap::new();
        let mut delisted: HashMap<(Protocol, String), Vec<Arc<Upstream>>> = HashMap::new();
        let mut all = Vec::new();
        let mut count = 0;
        let configured = records.len();
        let mut clients = Clients::new(settings);
        for rec in records {
            if !rec.enabled {
                continue;
            }
            // Cascaded conversation models keep their existing conversion options.
            // Other endpoints are advertised only when explicitly configured.
            let protocols: Vec<Protocol> =
                if rec.provider.speaks_all_protocols() && !rec.protocol.is_non_conversation() {
                    Protocol::ALL
                        .into_iter()
                        .filter(|p| !p.is_non_conversation())
                        .collect()
                } else {
                    vec![rec.protocol]
                };
            let models: Vec<String> = rec.models.iter().map(|m| m.model.clone()).collect();
            let mut groups = placement
                .memberships
                .get(&rec.id)
                .cloned()
                .unwrap_or_default();
            groups.sort_unstable_by_key(|(g, _)| *g);
            let Some(upstream) = Upstream::new(rec, &groups, &placement.orders, &mut clients)?
            else {
                continue;
            };
            let upstream = Arc::new(upstream);
            all.push(upstream.clone());
            count += 1;
            if !upstream.delisted.is_empty() {
                let mut names: Vec<&str> = upstream.delisted.iter().map(String::as_str).collect();
                names.sort_unstable();
                tracing::warn!(
                    upstream = %upstream.name,
                    models = ?names,
                    "the upstream no longer lists these models; not routing them to this upstream until an admin removes or keeps them"
                );
            }
            for &protocol in &protocols {
                for m in &models {
                    let into = if upstream.delisted.contains(m) {
                        &mut delisted
                    } else {
                        &mut grouped
                    };
                    into.entry((protocol, m.clone()))
                        .or_default()
                        .push(upstream.clone());
                }
            }
        }
        Ok(Self {
            table: fastllm_core::routing::Table::new(grouped),
            delisted: fastllm_core::routing::Table::new(delisted),
            all,
            upstreams: count,
            configured,
        })
    }

    /// The upstreams whose key is one of `ids`, each once.
    pub(super) fn upstreams_with_keys(&self, ids: &[i64]) -> Vec<Arc<Upstream>> {
        let mut seen = std::collections::HashSet::new();
        self.all
            .iter()
            .filter(|c| ids.contains(&c.key.id) && seen.insert(c.key.id))
            .cloned()
            .collect()
    }

    /// Ids of every key in the snapshot.
    pub(super) fn key_ids(&self) -> std::collections::HashSet<i64> {
        self.all.iter().map(|c| c.key.id).collect()
    }

    /// The view for `access`.
    pub(super) fn view(&self, access: &Access) -> Arc<fastllm_core::routing::View<Upstream>> {
        self.table.view(access)
    }
}

/// The routing table's health, for the console's status (see
/// [`super::AppState::health_summary`]).
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct HealthSummary {
    pub(crate) serving: usize,
    pub(crate) tripped: usize,
    /// Upstreams in the database, serving or not.
    pub(crate) configured: usize,
    /// Serving upstreams whose key is cooling down after a failure.
    pub(crate) cooling: usize,
}

/// Runtime state of one upstream; see [`super::AppState::upstream_runtime`].
#[derive(Debug, Clone, Copy)]
pub(crate) struct UpstreamRuntime {
    pub(crate) serving: bool,
    pub(crate) in_flight: u32,
    pub(crate) sessions: usize,
    pub(crate) tripped: bool,
}

/// One upstream try: an upstream, the protocol to speak to it, and a key.
pub(crate) type Attempt = fastllm_core::schedule::Attempt<Upstream>;

/// Every attempt for one request, in the order to try them.
pub(crate) type Plan = fastllm_core::schedule::Plan<Upstream>;

/// The groups a request on `plan` may be billed under, for a caller with
/// `access`: the reservation is estimated at the dearest of them.
pub(crate) fn plan_billing_groups(plan: &Plan, access: &Access) -> Vec<i64> {
    let api_key = api_key_groups(access);
    let mut g: Vec<i64> = plan
        .attempts()
        .iter()
        .flat_map(|a| fastllm_core::ledger::billing_groups(api_key, a.upstream.groups()))
        .collect();
    g.sort_unstable();
    g.dedup();
    g
}

/// The groups a caller is bound to; `None` for one that may use every
/// upstream.
pub(crate) fn api_key_groups(access: &Access) -> Option<&[i64]> {
    match access {
        Access::All => None,
        Access::Groups(g) => Some(g),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use fastllm_core::schedule::Load;
    use fastllm_store::{KeyRecord, ModelRoute};

    use super::*;

    /// An upstream record and its place, for [`routes`]: in group 1 at
    /// that place.
    struct Rec(UpstreamRecord, Place);

    fn rec(name: &str, priority: i64, weight: u32, enabled: bool, has_key: bool) -> Rec {
        Rec(
            UpstreamRecord {
                id: 0,
                uid: format!("uid-{name}"),
                sid: format!("up_{name}"),
                name: name.into(),
                protocol: Protocol::OpenAiChat,
                provider: Provider::Generic,
                base_url: "http://127.0.0.1:1".into(),
                proxy: None,
                enabled,
                cost_ratio_ppm: 1_000_000,
                settings: serde_json::Map::new(),
                remark: None,
                models: vec![ModelRoute {
                    model: "m".into(),
                    upstream_model: None,
                }],
                key: has_key.then(|| KeyRecord {
                    id: 0,
                    secret: format!("{name}-key"),
                    hint: String::new(),
                }),
                created_at: 0,
                updated_at: 0,
                origin_supplier_id: None,
                origin_gone_at: None,
            },
            Place { priority, weight },
        )
    }

    /// The group every [`routes`] upstream is in, at its place.
    const G: i64 = 1;

    /// Routes over `recs` (ids 1.. in order), each in group [`G`] at its
    /// place and also in `extra` groups `(upstream id, [group])` at the
    /// same place.
    fn routes(recs: Vec<Rec>, extra: &[(i64, &[i64])]) -> Routes {
        let mut m: HashMap<i64, Vec<(i64, Place)>> = HashMap::new();
        let recs = recs
            .into_iter()
            .enumerate()
            .map(|(i, Rec(mut r, place))| {
                r.id = i as i64 + 1;
                let gs = m.entry(r.id).or_default();
                gs.push((G, place));
                for (c, groups) in extra {
                    if *c == r.id {
                        gs.extend(groups.iter().map(|g| (*g, place)));
                    }
                }
                r
            })
            .collect();
        let placement = Placement {
            memberships: m,
            orders: ModelOrders::default(),
        };
        Routes::build(recs, &placement, &settings()).unwrap()
    }

    fn settings() -> Settings {
        Settings::from_lookup(|_| None).unwrap()
    }

    #[test]
    fn deepseek_official_endpoints_use_the_client_protocol() {
        let mut record = rec("deepseek", 1, 1, true, true);
        record.0.provider = Provider::DeepSeek;
        record.0.base_url = "https://api.deepseek.com/".into();
        let table = routes(vec![record], &[]);
        let view = table.view(&Access::All);
        for (client, expected) in [
            (Protocol::Anthropic, Protocol::Anthropic),
            (Protocol::OpenAiChat, Protocol::OpenAiChat),
            (Protocol::OpenAiResponses, Protocol::OpenAiResponses),
        ] {
            let targets = view.targets(client, "m", 0, &|_| Load::IDLE);
            assert_eq!(targets.len(), 1);
            assert_eq!(targets[0].0.wire_for(client, targets[0].1), expected);
        }
        let mut custom = rec("proxy", 1, 1, true, true);
        custom.0.provider = Provider::DeepSeek;
        let routes = routes(vec![custom], &[]);
        let targets = routes
            .view(&Access::All)
            .targets(Protocol::Anthropic, "m", 0, &|_| Load::IDLE);
        assert_eq!(
            targets[0].0.wire_for(Protocol::Anthropic, targets[0].1),
            Protocol::OpenAiChat
        );
    }

    #[test]
    fn official_conversation_routes_use_native_wires_only_when_enabled() {
        for (base, configured, client, conversion, expected) in [
            (
                "https://open.bigmodel.cn/api/coding/paas/v4",
                Protocol::OpenAiChat,
                Protocol::OpenAiResponses,
                true,
                Protocol::OpenAiResponses,
            ),
            (
                "https://open.bigmodel.cn/api/v1",
                Protocol::OpenAiResponses,
                Protocol::OpenAiChat,
                true,
                Protocol::OpenAiResponses,
            ),
            (
                "https://api.minimax.cn/anthropic",
                Protocol::Anthropic,
                Protocol::OpenAiResponses,
                true,
                Protocol::OpenAiResponses,
            ),
            (
                "https://api.minimax.cn/anthropic",
                Protocol::Anthropic,
                Protocol::OpenAiResponses,
                false,
                Protocol::Anthropic,
            ),
        ] {
            let mut record = rec("official", 1, 1, true, true);
            record.0.base_url = base.into();
            record.0.protocol = configured;
            record
                .0
                .settings
                .insert("allow_conversion".into(), conversion.into());
            let table = routes(vec![record], &[]);
            let targets = table
                .view(&Access::All)
                .targets(configured, "m", 0, &|_| Load::IDLE);
            assert_eq!(targets[0].0.wire_for(client, configured), expected);
        }
    }

    #[test]
    fn moonshot_search_checks_mapped_model_official_host_and_conversion_setting() {
        for (base, conversion, expected) in [
            ("https://api.moonshot.cn/anthropic", true, true),
            ("https://api.moonshot.ai/v1", true, true),
            ("https://api.moonshot.cn/anthropic", false, false),
            ("https://api.moonshot.cn.proxy.example", true, false),
        ] {
            let mut record = rec("moonshot", 1, 1, true, true);
            record.0.base_url = base.into();
            record.0.protocol = Protocol::Anthropic;
            record.0.models[0].upstream_model = Some("kimi-k3".into());
            record
                .0
                .settings
                .insert("allow_conversion".into(), conversion.into());
            let table = routes(vec![record], &[]);
            let targets = table
                .view(&Access::All)
                .targets(Protocol::Anthropic, "m", 0, &|_| Load::IDLE);
            let (upstream, configured) = &targets[0];
            assert_eq!(upstream.moonshot_search("m"), expected);
            assert!(!upstream.moonshot_search("kimi-k2.5"));
            assert_eq!(
                upstream.wire_for(Protocol::Anthropic, *configured),
                Protocol::Anthropic
            );
        }
    }

    #[test]
    fn moonshot_official_routes_each_conversation_protocol_natively() {
        for base in [
            "https://api.moonshot.cn",
            "https://api.moonshot.ai/anthropic",
        ] {
            for configured in [
                Protocol::OpenAiChat,
                Protocol::OpenAiResponses,
                Protocol::Anthropic,
            ] {
                let mut record = rec("moonshot", 1, 1, true, true);
                record.0.base_url = base.into();
                record.0.protocol = configured;
                let table = routes(vec![record], &[]);
                let view = table.view(&Access::All);
                for client in [
                    Protocol::OpenAiChat,
                    Protocol::OpenAiResponses,
                    Protocol::Anthropic,
                ] {
                    let targets = view.targets(client, "m", 0, &|_| Load::IDLE);
                    assert_eq!(targets.len(), 1);
                    let (upstream, configured_wire) = &targets[0];
                    let wire = upstream.wire_for(client, *configured_wire);
                    assert_eq!(wire, client);
                    let root = fastllm_providers::upstream::moonshot_official_root(base).unwrap();
                    let path = match client {
                        Protocol::OpenAiChat => "/v1/chat/completions",
                        Protocol::OpenAiResponses => "/v1/responses",
                        Protocol::Anthropic => "/anthropic/v1/messages",
                        _ => unreachable!(),
                    };
                    assert_eq!(
                        upstream.url(wire, "m", true, &upstream.key).unwrap(),
                        format!("{root}{path}")
                    );
                    let fastllm_providers::upstream::Auth::Headers(headers) = upstream
                        .provider
                        .auth(&upstream.base_url, wire, &upstream.key.cred)
                        .unwrap()
                    else {
                        panic!("expected headers")
                    };
                    assert!(headers.contains(&("authorization", "Bearer moonshot-key".into())));
                }
                assert!(
                    view.targets(Protocol::OpenAiEmbeddings, "m", 0, &|_| Load::IDLE)
                        .is_empty()
                );
            }
        }
        let mut disabled = rec("moonshot", 1, 1, true, true);
        disabled.0.base_url = "https://api.moonshot.cn".into();
        disabled
            .0
            .settings
            .insert("allow_conversion".into(), false.into());
        let table = routes(vec![disabled], &[]);
        assert!(
            table
                .view(&Access::All)
                .targets(Protocol::Anthropic, "m", 0, &|_| Load::IDLE)
                .is_empty()
        );
        let mut proxy = rec("proxy", 1, 1, true, true);
        proxy.0.base_url = "https://api.moonshot.cn.proxy.example".into();
        let table = routes(vec![proxy], &[]);
        let targets = table
            .view(&Access::All)
            .targets(Protocol::Anthropic, "m", 0, &|_| Load::IDLE);
        assert_eq!(
            targets[0].0.wire_for(Protocol::Anthropic, targets[0].1),
            Protocol::OpenAiChat
        );
    }

    fn groups(g: &[i64]) -> Access {
        Access::Groups(g.into())
    }

    fn picks(routes: &Routes, n: u64) -> HashMap<String, usize> {
        let view = routes.view(&groups(&[G]));
        let c = &view.by_model[&(Protocol::OpenAiChat, "m".to_owned())];
        let mut out = HashMap::new();
        for roll in 0..n {
            let first = c.in_order(roll, &|_| Load::IDLE).next().unwrap();
            *out.entry(first.name.to_string()).or_default() += 1;
        }
        out
    }

    /// The upstreams `access` reaches for model `m`, by name.
    fn view_names(r: &Routes, access: &Access) -> Vec<String> {
        let v = r.view(access);
        let mut names: Vec<String> = v
            .by_model
            .get(&(Protocol::OpenAiChat, "m".to_owned()))
            .map(|c| {
                c.in_order(0, &|_| Load::IDLE)
                    .map(|c| c.name.to_string())
                    .collect()
            })
            .unwrap_or_default();
        names.sort();
        names
    }

    #[test]
    fn scoped_api_keys_see_only_their_groups() {
        // All in group 1; b also in group 2.
        let r = routes(
            vec![
                rec("a", 0, 1, true, true),
                rec("b", 0, 1, true, true),
                rec("c", 0, 1, true, true),
            ],
            &[(2, &[2])],
        );
        assert_eq!(view_names(&r, &groups(&[G])), ["a", "b", "c"]);
        assert_eq!(view_names(&r, &groups(&[2])), ["b"]);
        assert_eq!(view_names(&r, &groups(&[G, 2])), ["a", "b", "c"], "union");
        assert!(
            view_names(&r, &groups(&[])).is_empty(),
            "no groups means nothing"
        );
        assert!(view_names(&r, &groups(&[9])).is_empty());
    }

    #[test]
    fn first_choice_is_from_the_highest_tier() {
        let r = routes(
            vec![
                rec("low", 1, 100, true, true),
                rec("high", 5, 1, true, true),
            ],
            &[],
        );
        assert_eq!(picks(&r, 100), HashMap::from([("high".to_owned(), 100)]));
    }

    #[test]
    fn weights_split_traffic() {
        let r = routes(
            vec![rec("a", 0, 3, true, true), rec("b", 0, 1, true, true)],
            &[],
        );
        let p = picks(&r, 400);
        assert_eq!((p["a"], p["b"]), (300, 100));
    }

    #[test]
    fn disabled_upstreams_and_keys_are_skipped() {
        let r = routes(
            vec![
                rec("off", 9, 1, false, true),
                rec("nokey", 9, 1, true, false),
                rec("on", 0, 1, true, true),
            ],
            &[],
        );
        assert_eq!(r.upstreams, 1);
        assert_eq!(picks(&r, 5), HashMap::from([("on".to_owned(), 5)]));
    }

    #[test]
    fn a_upstream_uses_its_own_key() {
        let Rec(r, _) = rec("a", 0, 1, true, true);
        let ch = Upstream::new(
            r,
            &[],
            &ModelOrders::default(),
            &mut Clients::new(&settings()),
        )
        .unwrap()
        .unwrap();
        match &ch.key.cred {
            Credential::Key(k) => assert_eq!(k, "a-key"),
            other => panic!("{other:?}"),
        }
    }
}
