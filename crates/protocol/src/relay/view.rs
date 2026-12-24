//! Request inspection: the routing and pricing fields borrowed out of a
//! request body without parsing the rest.

use std::borrow::Cow;

use serde::Deserialize;
use serde_json::value::RawValue;

use super::Protocol;

/// Routing fields borrowed from a request body. Unknown and large fields
/// (messages, images, tools) are skipped by the parser, not copied.
#[derive(Debug, Default, Deserialize)]
pub struct RequestView<'a> {
    /// Model name. Absent for Gemini, where the model is in the URL path.
    #[serde(default, borrow, deserialize_with = "borrowed_str")]
    pub model: Option<Cow<'a, str>>,
    #[serde(default)]
    pub stream: Option<bool>,
    /// Claude Code server-side tool approval.
    #[serde(default, borrow)]
    pub safeguards: Option<&'a RawValue>,
    /// OpenAI Chat only.
    #[serde(default, borrow)]
    pub stream_options: Option<&'a RawValue>,
    /// OpenAI Chat / Anthropic end-user id; Anthropic nests it in `metadata`.
    #[serde(default, borrow, deserialize_with = "borrowed_str")]
    pub user: Option<Cow<'a, str>>,
    /// OpenAI Responses: request depends on server-side state.
    #[serde(default, borrow, deserialize_with = "borrowed_str")]
    pub previous_response_id: Option<Cow<'a, str>>,
    /// OpenAI Chat / Responses `service_tier`.
    #[serde(default, borrow, deserialize_with = "borrowed_str")]
    pub service_tier: Option<Cow<'a, str>>,
    /// Gemini `serviceTier`.
    #[serde(
        default,
        borrow,
        rename = "serviceTier",
        deserialize_with = "borrowed_str"
    )]
    pub gemini_service_tier: Option<Cow<'a, str>>,
    /// Anthropic `speed`; `fast` costs more.
    #[serde(default, borrow, deserialize_with = "borrowed_str")]
    pub speed: Option<Cow<'a, str>>,
    /// Tools, read only for their kind.
    #[serde(default, borrow)]
    pub tools: Option<Vec<ToolView<'a>>>,
    /// OpenAI Chat: the search models' web search.
    #[serde(default, borrow)]
    pub web_search_options: Option<&'a RawValue>,
    /// Output cap: Anthropic and legacy OpenAI Chat.
    #[serde(default)]
    pub max_tokens: Option<u64>,
    /// Output cap: OpenAI Chat.
    #[serde(default)]
    pub max_completion_tokens: Option<u64>,
    /// Output cap: OpenAI Responses.
    #[serde(default)]
    pub max_output_tokens: Option<u64>,
    /// Gemini: `generationConfig.maxOutputTokens`.
    #[serde(default, rename = "generationConfig", alias = "generation_config")]
    pub generation_config: Option<GenerationConfigView>,
    /// OpenAI Chat / Responses: groups requests that share a prompt prefix;
    /// Codex sends its conversation id.
    #[serde(default, borrow, deserialize_with = "borrowed_str")]
    pub prompt_cache_key: Option<Cow<'a, str>>,
    /// Anthropic `metadata`, read only for `user_id`.
    #[serde(default, borrow)]
    pub metadata: Option<MetadataView<'a>>,
}

/// Anthropic `metadata`. Claude Code puts its session in `user_id`.
#[derive(Debug, Default, Deserialize)]
pub struct MetadataView<'a> {
    #[serde(default, borrow, deserialize_with = "borrowed_str")]
    pub user_id: Option<Cow<'a, str>>,
}

/// Gemini `generationConfig`, read only for the output cap.
#[derive(Debug, Default, Deserialize)]
pub struct GenerationConfigView {
    #[serde(default, rename = "maxOutputTokens", alias = "max_output_tokens")]
    pub max_output_tokens: Option<u64>,
}

/// What kind of tool an entry of `tools` is. Function tools' schemas are
/// skipped by the parser, not copied.
#[derive(Debug, Default, Deserialize)]
pub struct ToolView<'a> {
    /// Anthropic and OpenAI: `function`, `web_search_20250305`,
    /// `web_search`, `file_search`, ...
    #[serde(default, borrow, rename = "type", deserialize_with = "borrowed_str")]
    pub kind: Option<Cow<'a, str>>,
    /// Gemini names a built-in tool by its key.
    #[serde(default, alias = "google_search")]
    #[serde(rename = "googleSearch")]
    pub google_search: Option<serde::de::IgnoredAny>,
    #[serde(default, alias = "google_search_retrieval")]
    #[serde(rename = "googleSearchRetrieval")]
    pub google_search_retrieval: Option<serde::de::IgnoredAny>,
    #[serde(default, alias = "enterprise_web_search")]
    #[serde(rename = "enterpriseWebSearch")]
    pub enterprise_web_search: Option<serde::de::IgnoredAny>,
    #[serde(default, alias = "google_maps")]
    #[serde(rename = "googleMaps")]
    pub google_maps: Option<serde::de::IgnoredAny>,
}

/// Hosted tools a request turns on that cost more than their tokens.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PaidTools {
    /// Web search, billed per search (or per grounded request).
    pub web_search: bool,
    /// A tool with a fee the gateway does not price, by name.
    pub unpriced: Option<&'static str>,
}

/// Deserializes an optional string, borrowing from the input when it has no
/// escape sequences. serde's derive only borrows a bare `Cow<str>`, not one
/// wrapped in `Option`.
fn borrowed_str<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Cow<'de, str>>, D::Error> {
    struct V;
    impl<'de> serde::de::Visitor<'de> for V {
        type Value = Option<Cow<'de, str>>;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("a string or null")
        }
        fn visit_borrowed_str<E: serde::de::Error>(self, v: &'de str) -> Result<Self::Value, E> {
            Ok(Some(Cow::Borrowed(v)))
        }
        fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
            Ok(Some(Cow::Owned(v.to_owned())))
        }
        fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_some<D: serde::Deserializer<'de>>(self, d: D) -> Result<Self::Value, D::Error> {
            d.deserialize_str(self)
        }
    }
    d.deserialize_option(V)
}

impl<'a> RequestView<'a> {
    /// Parses only the routing fields of `body`.
    ///
    /// # Errors
    /// Returns an error when `body` is not a JSON object.
    pub fn parse(body: &'a [u8]) -> Result<Self, serde_json::Error> {
        serde_json::from_slice(body)
    }

    /// Whether the client asked for a streamed response (body field; Gemini
    /// selects streaming by endpoint instead).
    pub fn is_stream(&self) -> bool {
        self.stream.unwrap_or(false)
    }

    /// The conversation this request belongs to, as the client names it:
    /// Anthropic's `metadata.user_id` (Claude Code's session), or OpenAI's
    /// `prompt_cache_key` (Codex's conversation). The gateway does not
    /// guess one from the messages.
    pub fn session(&self) -> Option<&str> {
        self.metadata
            .as_ref()
            .and_then(|m| m.user_id.as_deref())
            .or(self.prompt_cache_key.as_deref())
            .filter(|s| !s.trim().is_empty())
    }

    /// The most output tokens the request allows, if it says.
    pub fn max_output(&self) -> Option<u64> {
        self.max_completion_tokens
            .or(self.max_output_tokens)
            .or(self.max_tokens)
            .or(self
                .generation_config
                .as_ref()
                .and_then(|g| g.max_output_tokens))
    }

    /// Hosted tools in the request that are billed beyond tokens.
    ///
    /// Not priced, so reported in `unpriced`: OpenAI's `file_search`,
    /// `code_interpreter` and `image_generation` tools (per call, per
    /// container, per image), Anthropic's code execution (per container
    /// hour), Gemini's Google Maps grounding.
    pub fn paid_tools(&self) -> PaidTools {
        let mut out = PaidTools {
            web_search: self.web_search_options.is_some(),
            unpriced: None,
        };
        for t in self.tools.iter().flatten() {
            if t.google_search.is_some()
                || t.google_search_retrieval.is_some()
                || t.enterprise_web_search.is_some()
            {
                out.web_search = true;
            }
            if t.google_maps.is_some() {
                out.unpriced.get_or_insert("google_maps");
            }
            let Some(kind) = t.kind.as_deref() else {
                continue;
            };
            if kind.starts_with("web_search") {
                out.web_search = true;
            }
            let unpriced = match kind {
                "file_search" => Some("file_search"),
                "code_interpreter" => Some("code_interpreter"),
                "image_generation" => Some("image_generation"),
                k if k.starts_with("code_execution") => Some("code_execution"),
                _ => None,
            };
            if let Some(u) = unpriced {
                out.unpriced.get_or_insert(u);
            }
        }
        out
    }

    /// The priced processing the request asks for. Anthropic's
    /// `service_tier` (`auto`, `standard_only`) does not change the price,
    /// so only `speed` is read for it.
    pub fn speed_tier(&self, protocol: Protocol) -> SpeedTier {
        match protocol {
            Protocol::OpenAiChat | Protocol::OpenAiResponses => SpeedTier {
                service_tier: self
                    .service_tier
                    .as_deref()
                    .and_then(ServiceTier::from_wire),
                fast: None,
            },
            Protocol::Gemini => SpeedTier {
                service_tier: self
                    .gemini_service_tier
                    .as_deref()
                    .and_then(ServiceTier::from_wire),
                fast: None,
            },
            Protocol::OpenAiEmbeddings | Protocol::Rerank => SpeedTier::default(),
            Protocol::Anthropic => SpeedTier {
                service_tier: None,
                fast: self.speed.as_deref().map(|s| s == "fast"),
            },
        }
    }
}

/// A priced service tier: OpenAI's and Gemini's `service_tier`. Ordered
/// from cheapest to dearest.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum ServiceTier {
    /// Slower, cheaper.
    Flex,
    Standard,
    /// Faster, dearer. OpenAI's `fast` is the same tier.
    Priority,
    /// OpenAI Responses only, dearer than priority.
    Ultrafast,
}

impl ServiceTier {
    /// The tier a wire value names. `None` for `auto`, absent and unknown
    /// values: the upstream picks, and says which in its response.
    /// `scale` (OpenAI's reserved capacity) is billed by contract, at
    /// standard list prices.
    #[must_use]
    pub fn from_wire(s: &str) -> Option<Self> {
        match s {
            "default" | "standard" | "scale" | "unspecified" => Some(Self::Standard),
            "flex" => Some(Self::Flex),
            "priority" | "fast" => Some(Self::Priority),
            "ultrafast" => Some(Self::Ultrafast),
            _ => None,
        }
    }

    /// Stored name.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Standard => "standard",
            Self::Flex => "flex",
            Self::Priority => "priority",
            Self::Ultrafast => "ultrafast",
        }
    }

    /// Inverse of [`Self::as_str`].
    #[must_use]
    pub fn from_name(s: &str) -> Option<Self> {
        [Self::Flex, Self::Standard, Self::Priority, Self::Ultrafast]
            .into_iter()
            .find(|t| t.as_str() == s)
    }
}

/// How a request is processed, as far as the price goes: asked for in the
/// request, or reported back in the response. `None` fields are not
/// stated.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SpeedTier {
    pub service_tier: Option<ServiceTier>,
    /// Anthropic `speed: fast`.
    pub fast: Option<bool>,
}

impl SpeedTier {
    /// Each field of `self`, or of `other` where `self` states nothing.
    #[must_use]
    pub fn or(self, other: Self) -> Self {
        Self {
            service_tier: self.service_tier.or(other.service_tier),
            fast: self.fast.or(other.fast),
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::relay::*;

    #[test]
    fn view_borrows_routing_fields() {
        let body = br#"{"messages":[{"role":"user","content":"hi"}],"model":"gpt-4o","stream":true,"user":"u1"}"#;
        let v = RequestView::parse(body).unwrap();
        assert_eq!(v.model.as_deref(), Some("gpt-4o"));
        assert!(
            matches!(v.model, Some(Cow::Borrowed(_))),
            "model is borrowed, not copied"
        );
        assert!(v.is_stream());
        assert_eq!(v.user.as_deref(), Some("u1"));
    }

    #[test]
    fn requested_and_reported_tiers() {
        let tier = |p, body: &[u8]| RequestView::parse(body).unwrap().speed_tier(p);
        assert_eq!(
            tier(
                Protocol::OpenAiChat,
                br#"{"model":"m","service_tier":"priority"}"#
            )
            .service_tier,
            Some(ServiceTier::Priority)
        );
        assert_eq!(
            tier(Protocol::OpenAiResponses, br#"{"service_tier":"fast"}"#).service_tier,
            Some(ServiceTier::Priority),
            "fast is OpenAI's name for priority"
        );
        assert_eq!(
            tier(Protocol::OpenAiChat, br#"{"service_tier":"auto"}"#),
            SpeedTier::default()
        );
        assert_eq!(
            tier(Protocol::Gemini, br#"{"serviceTier":"flex"}"#).service_tier,
            Some(ServiceTier::Flex)
        );
        assert_eq!(
            tier(
                Protocol::Anthropic,
                br#"{"speed":"fast","service_tier":"auto"}"#
            ),
            SpeedTier {
                service_tier: None,
                fast: Some(true)
            }
        );

        let chat =
            br#"{"service_tier":"default","usage":{"prompt_tokens":1,"completion_tokens":1}}"#;
        assert_eq!(
            response_usage(Protocol::OpenAiChat, chat)
                .unwrap()
                .speed_tier
                .service_tier,
            Some(ServiceTier::Standard)
        );
        let done = br#"{"type":"response.completed","response":{"service_tier":"flex","usage":{"input_tokens":1,"output_tokens":1}}}"#;
        assert_eq!(
            stream_event_usage(Protocol::OpenAiResponses, done)
                .unwrap()
                .speed_tier
                .service_tier,
            Some(ServiceTier::Flex)
        );
        let claude = br#"{"usage":{"input_tokens":1,"output_tokens":1,"speed":"standard"}}"#;
        assert_eq!(
            response_usage(Protocol::Anthropic, claude)
                .unwrap()
                .speed_tier
                .fast,
            Some(false)
        );
        let gemini = br#"{"usageMetadata":{"promptTokenCount":1,"serviceTier":"priority"}}"#;
        assert_eq!(
            response_usage(Protocol::Gemini, gemini)
                .unwrap()
                .speed_tier
                .service_tier,
            Some(ServiceTier::Priority)
        );
        // A later stream event without a tier keeps the earlier one.
        let mut u = response_usage(Protocol::Anthropic, claude).unwrap();
        u.merge(Usage {
            output: 5,
            ..Usage::default()
        });
        assert_eq!(u.speed_tier.fast, Some(false));
    }

    #[test]
    fn sessions_are_read() {
        let session = |body: &[u8]| {
            RequestView::parse(body)
                .unwrap()
                .session()
                .map(str::to_owned)
        };
        assert_eq!(
            session(br#"{"metadata":{"user_id":"user_abc_session_123"}}"#).as_deref(),
            Some("user_abc_session_123")
        );
        assert_eq!(
            session(br#"{"prompt_cache_key":"conv-1"}"#).as_deref(),
            Some("conv-1")
        );
        assert_eq!(session(br#"{"metadata":{"user_id":" "}}"#), None);
        assert_eq!(session(br#"{"model":"m","user":"u"}"#), None);
    }

    #[test]
    fn output_caps_are_read() {
        let cap = |body: &[u8]| RequestView::parse(body).unwrap().max_output();
        assert_eq!(cap(br#"{"max_tokens":100}"#), Some(100));
        assert_eq!(
            cap(br#"{"max_tokens":100,"max_completion_tokens":50}"#),
            Some(50)
        );
        assert_eq!(cap(br#"{"max_output_tokens":7}"#), Some(7));
        assert_eq!(
            cap(br#"{"generationConfig":{"maxOutputTokens":9}}"#),
            Some(9)
        );
        assert_eq!(cap(br#"{"model":"m"}"#), None);
    }

    #[test]
    fn paid_tools_are_found() {
        let tools = |body: &[u8]| RequestView::parse(body).unwrap().paid_tools();
        assert_eq!(
            tools(br#"{"tools":[{"type":"function","function":{"name":"f","parameters":{}}}]}"#),
            PaidTools::default()
        );
        assert!(
            tools(br#"{"tools":[{"type":"web_search_20250305","name":"web_search"}]}"#).web_search
        );
        assert!(tools(br#"{"tools":[{"type":"web_search_preview"}]}"#).web_search);
        assert!(tools(br#"{"web_search_options":{}}"#).web_search);
        assert!(tools(br#"{"tools":[{"googleSearch":{}}]}"#).web_search);
        assert!(tools(br#"{"tools":[{"google_search":{}}]}"#).web_search);
        assert_eq!(
            tools(br#"{"tools":[{"type":"code_interpreter","container":{"type":"auto"}}]}"#)
                .unpriced,
            Some("code_interpreter")
        );
        assert_eq!(
            tools(br#"{"tools":[{"googleMaps":{}}]}"#).unpriced,
            Some("google_maps")
        );
    }
}
