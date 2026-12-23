//! Request and response bodies of `/api/admin/upstreams`.

use fastllm_protocol::relay::Protocol;
use fastllm_providers::Provider;
use serde::{Deserialize, Serialize};

/// Wire protocol an upstream speaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub(crate) enum ProtocolName {
    OpenaiChat,
    OpenaiResponses,
    Anthropic,
    Gemini,
    OpenaiEmbeddings,
    Rerank,
}

impl From<ProtocolName> for Protocol {
    fn from(p: ProtocolName) -> Self {
        match p {
            ProtocolName::OpenaiChat => Self::OpenAiChat,
            ProtocolName::OpenaiResponses => Self::OpenAiResponses,
            ProtocolName::Anthropic => Self::Anthropic,
            ProtocolName::Gemini => Self::Gemini,
            ProtocolName::OpenaiEmbeddings => Self::OpenAiEmbeddings,
            ProtocolName::Rerank => Self::Rerank,
        }
    }
}

impl From<Protocol> for ProtocolName {
    fn from(p: Protocol) -> Self {
        match p {
            Protocol::OpenAiChat => Self::OpenaiChat,
            Protocol::OpenAiResponses => Self::OpenaiResponses,
            Protocol::Anthropic => Self::Anthropic,
            Protocol::Gemini => Self::Gemini,
            Protocol::OpenAiEmbeddings => Self::OpenaiEmbeddings,
            Protocol::Rerank => Self::Rerank,
        }
    }
}

/// Vendor rules the gateway applies: `generic` for none.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub(crate) enum ProviderName {
    #[default]
    Generic,
    Deepseek,
    Fastllm,
    Azure,
    Bedrock,
    Vertex,
    Tokenspeed,
}

impl From<ProviderName> for Provider {
    fn from(p: ProviderName) -> Self {
        match p {
            ProviderName::Generic => Self::Generic,
            ProviderName::Deepseek => Self::DeepSeek,
            ProviderName::Fastllm => Self::Fastllm,
            ProviderName::Azure => Self::Azure,
            ProviderName::Bedrock => Self::Bedrock,
            ProviderName::Vertex => Self::Vertex,
            ProviderName::Tokenspeed => Self::TokenSpeed,
        }
    }
}

impl From<Provider> for ProviderName {
    fn from(p: Provider) -> Self {
        match p {
            Provider::Generic => Self::Generic,
            Provider::DeepSeek => Self::Deepseek,
            Provider::Fastllm => Self::Fastllm,
            Provider::Azure => Self::Azure,
            Provider::Bedrock => Self::Bedrock,
            Provider::Vertex => Self::Vertex,
            Provider::TokenSpeed => Self::Tokenspeed,
        }
    }
}

/// A model an upstream serves.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub(crate) struct UpstreamModel {
    /// Name clients request.
    pub(super) model: String,
    /// Name sent upstream; `null` for the same name.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    pub(super) upstream_model: Option<String>,
}

/// An upstream's key as listed: never its value. Its id changes
/// when the key is replaced.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct UpstreamKey {
    pub(super) id: i64,
    /// Last four characters, e.g. `…a1B2`.
    pub(super) hint: String,
}

/// A model an upstream's key does not serve, and until when that is
/// assumed.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct MissingModel {
    pub(super) model: String,
    /// Unix milliseconds; after it the upstream is tried for the model
    /// again.
    pub(super) until: u64,
}

/// What the relay knows about an upstream right now.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct UpstreamRuntime {
    /// In the routing table: enabled, with a key its provider can use.
    pub(super) serving: bool,
    /// Unix milliseconds until which the relay passes the upstream over
    /// after its key failed; `null` when healthy.
    pub(super) cooling_until: Option<u64>,
    /// Models the upstream's key does not serve, as learnt from the
    /// upstream (a "no such model" answer, or a check). The upstream keeps
    /// serving the others; these go to other upstreams.
    pub(super) missing_models: Vec<MissingModel>,
    pub(super) in_flight: u32,
    /// Sessions bound to the upstream and used recently.
    pub(super) sessions: u32,
    /// Failing too often: passed over for a short while.
    pub(super) tripped: bool,
}

/// Requests the upstream served over the last 24 hours.
#[derive(Debug, Clone, Default, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct UpstreamUsage {
    pub(super) requests: u64,
    /// Hour start in Unix milliseconds and request count, oldest first.
    pub(super) hourly: Vec<(i64, u64)>,
    pub(super) failed: u64,
    /// Mean milliseconds to the first byte.
    pub(super) avg_first_byte_ms: Option<u32>,
    /// Unix milliseconds of the newest request; `null` for none.
    pub(super) last_used_at: Option<i64>,
}

/// How one of the upstream's models did over the last 24 hours. Only
/// models that were requested are listed.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct ModelHealth {
    /// Model as clients name it.
    pub(super) model: String,
    pub(super) requests: u64,
    pub(super) failed: u64,
    /// Unix milliseconds of the newest request.
    pub(super) last_at: i64,
    /// HTTP status of the newest request.
    pub(super) last_status: u16,
    /// The newest request got its answer.
    pub(super) last_ok: bool,
}

/// An upstream as listed.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct Upstream {
    pub(super) id: i64,
    /// Global, immutable identity.
    pub(super) uid: String,
    /// Short public id (`up_` and ten hex digits), used in the console's
    /// links.
    pub(super) sid: String,
    pub(super) name: String,
    pub(super) protocol: ProtocolName,
    pub(super) provider: ProviderName,
    pub(super) base_url: String,
    pub(super) proxy: Option<String>,
    pub(super) enabled: bool,
    pub(super) remark: Option<String>,
    /// Upstream cost multiplier in parts per million, visible to platform owners.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub(super) cost_ratio_ppm: Option<i64>,
    pub(super) models: Vec<UpstreamModel>,
    /// Its upstream key; `null` only for an upstream left without one,
    /// which cannot serve.
    pub(super) key: Option<UpstreamKey>,
    /// The groups the upstream belongs to, ascending by id, each with its
    /// place in the group's order.
    pub(super) groups: Vec<Membership>,
    /// `key: value` labels for sorting and filtering; they do not route.
    pub(super) tags: Vec<crate::admin::reports::TagView>,
    /// Most requests in flight at once; `null`: no limit.
    pub(super) max_concurrency: Option<u32>,
    /// Most sessions at once; `null`: no limit.
    pub(super) max_sessions: Option<u32>,
    /// Seconds to wait for the first byte; `null`: the gateway default.
    pub(super) first_byte_timeout_secs: Option<u32>,
    /// Accepts requests converted from another protocol.
    pub(super) allow_conversion: bool,
    /// The model tests and cooldown probes use by default; `null`: the
    /// first model.
    pub(super) test_model: Option<String>,
    /// Unix seconds.
    pub(super) created_at: i64,
    /// Unix seconds of the last change to its settings.
    pub(super) updated_at: i64,
    /// The supplier it was synced from; `null` for one made here.
    pub(super) origin_supplier_id: Option<i64>,
    /// Unix seconds since when the supplier no longer gives it out; it
    /// is kept, and no longer updated from there.
    pub(super) origin_gone_at: Option<i64>,
    pub(super) runtime: UpstreamRuntime,
    pub(super) usage: UpstreamUsage,
    pub(super) model_health: Vec<ModelHealth>,
    /// What the upstream's model listing said when last checked.
    pub(super) listing: ModelListing,
    /// When each model (client name, looked up by its upstream name) was
    /// released, as far as the bundled catalog knows: `YYYY-MM-DD` or
    /// `YYYY-MM`. Models it does not know are left out. For listing the
    /// newest first.
    pub(super) released: std::collections::BTreeMap<String, String>,
}

/// A model an upstream lists, in `POST /api/admin/upstreams/models`.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct ListedModel {
    pub(super) id: String,
    /// When it was released, as far as the bundled catalog knows; `null`
    /// when it does not know the model.
    pub(super) released: Option<String>,
}

/// An upstream's models against its upstream's listing, as last checked by
/// an admin (`POST /upstreams/{id}/upstream-models/check`).
#[derive(Debug, Clone, Default, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct ModelListing {
    /// Unix milliseconds of the check; `null` when never checked.
    pub(super) checked_at: Option<i64>,
    /// How many models the listing had.
    pub(super) listed: u32,
    /// The upstream's models (client names) the listing no longer has.
    /// Requests for them skip this upstream until they are removed, kept,
    /// or listed again.
    pub(super) delisted: Vec<String>,
    /// Listed models the upstream does not serve and that are not ignored,
    /// the newest releases first.
    pub(super) new_models: Vec<String>,
    /// Listed models the admin chose not to add.
    pub(super) ignored: Vec<String>,
    /// Models kept although the listing lacks them.
    pub(super) kept: Vec<String>,
}

/// Body of `POST /api/admin/upstreams/{id}/upstream-models/apply`: what to
/// do with what the last check found. Scripts may omit a list.
#[derive(Debug, Default, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub(crate) struct ApplyListing {
    /// New models to add to the upstream.
    #[serde(default)]
    pub(super) add: Vec<String>,
    /// New models not to offer again (until the next check).
    #[serde(default)]
    pub(super) ignore: Vec<String>,
    /// Delisted models to remove from the upstream.
    #[serde(default)]
    pub(super) remove: Vec<String>,
    /// Delisted models to keep serving.
    #[serde(default)]
    pub(super) keep: Vec<String>,
}

/// An upstream's place in one group's failover order: the order belongs to
/// the group, so one upstream can lead one group and back up another.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct Membership {
    /// The group's id (in an upstream) or the upstream's (in a group).
    pub(crate) id: i64,
    /// Higher is tried first; equal priorities share one level.
    pub(crate) priority: i64,
    /// Share of its level's traffic while the level's upstreams are
    /// equally busy.
    pub(crate) weight: u32,
}

impl Membership {
    pub(crate) fn of(id: i64, place: fastllm_store::Place) -> Self {
        Self {
            id,
            priority: place.priority,
            weight: place.weight,
        }
    }
}

/// One membership to set: a group for an upstream, or an upstream for a
/// group. A place left out keeps the current one, or for a new member
/// starts at priority 0, standard weight (2). Scripts may send a bare id
/// for that.
#[derive(Debug, Clone, Copy, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(from = "MembershipWire")]
pub(crate) struct MembershipInput {
    pub(crate) id: i64,
    #[cfg_attr(feature = "ts", ts(optional))]
    pub(crate) priority: Option<i64>,
    #[cfg_attr(feature = "ts", ts(optional))]
    pub(crate) weight: Option<u32>,
}

/// What [`MembershipInput`] accepts: `{id, priority?, weight?}` or `id`.
#[derive(Deserialize)]
#[serde(untagged)]
enum MembershipWire {
    Id(i64),
    Full {
        id: i64,
        #[serde(default)]
        priority: Option<i64>,
        #[serde(default)]
        weight: Option<u32>,
    },
}

impl From<MembershipWire> for MembershipInput {
    fn from(w: MembershipWire) -> Self {
        match w {
            MembershipWire::Id(id) => Self {
                id,
                priority: None,
                weight: None,
            },
            MembershipWire::Full {
                id,
                priority,
                weight,
            } => Self {
                id,
                priority,
                weight,
            },
        }
    }
}

impl MembershipInput {
    /// The place to set, given the current one if it is already a member.
    pub(crate) fn place(&self, current: Option<fastllm_store::Place>) -> fastllm_store::Place {
        let base = current.unwrap_or(fastllm_store::DEFAULT_PLACE);
        fastllm_store::Place {
            priority: self.priority.unwrap_or(base.priority),
            weight: self.weight.unwrap_or(base.weight),
        }
    }
}

/// Body of `POST /api/admin/upstreams` and `PUT /api/admin/upstreams/{id}`:
/// the whole upstream. Scripts may omit fields with a default (enabled, no
/// limits, no groups); the TypeScript type requires them, since the UI
/// always sends the whole form.
#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub(crate) struct UpstreamInput {
    pub(super) name: String,
    pub(super) protocol: ProtocolName,
    #[serde(default)]
    pub(super) provider: ProviderName,
    pub(super) base_url: String,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    pub(super) proxy: Option<String>,
    #[serde(default = "yes")]
    pub(super) enabled: bool,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    pub(super) remark: Option<String>,
    pub(super) models: Vec<UpstreamModel>,
    /// The upstream key, in plaintext. Required on create; on update,
    /// `null` or omitted keeps the current one, a value replaces it.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    pub(super) key: Option<String>,
    /// The groups the upstream is in, exactly these, each at its place
    /// (see [`MembershipInput`]).
    #[serde(default)]
    pub(super) groups: Vec<MembershipInput>,
    /// The upstream's tags, replacing its current ones.
    #[serde(default)]
    pub(super) tags: Vec<crate::admin::reports::TagView>,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    pub(super) max_concurrency: Option<u32>,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    pub(super) max_sessions: Option<u32>,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    pub(super) first_byte_timeout_secs: Option<u32>,
    #[serde(default = "yes")]
    pub(super) allow_conversion: bool,
    /// One of `models`, for tests and cooldown probes; `null` or omitted:
    /// the first.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    pub(super) test_model: Option<String>,
}

/// Body of `POST /api/admin/upstreams/batch`: one upstream per key, all
/// alike but for the key, the first named `name` and the others
/// `<name>-2`, `<name>-3`, ...
#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub(crate) struct BatchUpstreamInput {
    /// The upstreams' settings; its `key` is ignored.
    pub(super) upstream: UpstreamInput,
    /// The upstream keys, in plaintext: one upstream each, in this order.
    pub(super) keys: Vec<String>,
}

/// Body of `PATCH /api/admin/upstreams/{id}`.
#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub(crate) struct ToggleUpstreamRequest {
    pub(super) enabled: bool,
}

/// Body of `POST /api/admin/upstreams/{id}/test`; may be omitted.
#[derive(Debug, Default, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub(crate) struct TestModelRequest {
    /// The model, as clients name it: one of the upstream's (sent under
    /// its upstream name), or any other, sent as it is (to try an
    /// upstream's model before adding it). Defaults to the upstream's test
    /// model, else its first.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    pub(super) model: Option<String>,
    /// Ask for a streamed answer.
    #[serde(default)]
    pub(super) stream: bool,
}

/// Body of `POST /api/admin/upstreams/test`: one model on an unsaved target.
#[derive(Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub(crate) struct TestDraftModelRequest {
    pub(super) protocol: ProtocolName,
    pub(super) provider: ProviderName,
    pub(super) base_url: String,
    pub(super) key: String,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    pub(super) proxy: Option<String>,
    pub(super) model: String,
    #[serde(default)]
    pub(super) stream: bool,
}

/// What testing one model of an upstream found: a real request ("hi", at
/// most 16 tokens out) sent like a client's, logged in the request log
/// as a test.
#[derive(Debug, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct ModelTest {
    /// The model as clients name it.
    pub(super) model: String,
    pub(super) stream: bool,
    /// The model answered: a success status and a body with output and
    /// no error in it.
    pub(super) ok: bool,
    /// Upstream HTTP status; `null` when no response came.
    pub(super) status: Option<u16>,
    /// Until the answer was read in full.
    pub(super) latency_ms: u32,
    /// Until the response headers; `null` when none came.
    pub(super) first_byte_ms: Option<u32>,
    /// Why it failed, from the upstream's answer or the transport error.
    pub(super) error: Option<String>,
    /// The start of the model's reply; empty when it spent its tokens
    /// thinking.
    pub(super) reply: String,
    pub(super) input_tokens: u64,
    /// Output tokens, reasoning included.
    pub(super) output_tokens: u64,
    /// The request's id in the request log.
    pub(super) request_id: String,
}

/// Body of `POST /api/admin/upstreams/models`: where to list models. Give
/// `key`, or `upstream_id` to use that upstream's key.
#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub(crate) struct ListModelsRequest {
    pub(super) protocol: ProtocolName,
    /// Defaults to the upstream's when `upstream_id` is given, else generic.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    pub(super) provider: Option<ProviderName>,
    pub(super) base_url: String,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    pub(super) key: Option<String>,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    pub(super) upstream_id: Option<i64>,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    pub(super) proxy: Option<String>,
}

fn yes() -> bool {
    true
}
