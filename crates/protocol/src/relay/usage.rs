//! Token usage normalized across protocols, read from a complete response
//! or from individual SSE events.

use serde::Deserialize;

use super::{Protocol, ServiceTier, SpeedTier};

/// Token usage normalized across protocols, for billing.
///
/// Each field is disjoint: `input` excludes cached tokens and cache writes,
/// `output` excludes reasoning. That removes the per-vendor differences:
/// Anthropic's `input_tokens` already excludes cache, OpenAI's and Gemini's
/// include cache reads; Gemini reports thinking tokens separately from
/// candidates, OpenAI includes reasoning in `output_tokens`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Usage {
    /// Uncached input tokens.
    pub input: u64,
    /// Input tokens served from the prompt cache.
    pub cache_read: u64,
    /// Input tokens written to the prompt cache (all TTLs).
    pub cache_write: u64,
    /// The part of `cache_write` written with long retention (Anthropic's
    /// 1-hour cache, OpenAI's 12-hour retention), which costs more.
    pub cache_write_long: u64,
    /// Visible output tokens.
    pub output: u64,
    /// Reasoning / thinking tokens.
    pub reasoning: u64,
    /// The part of `input` that is audio, which some models price higher.
    pub audio_input: u64,
    /// The part of `cache_read` that is audio.
    pub audio_cache_read: u64,
    /// The part of `output` that is audio.
    pub audio_output: u64,
    /// The image portions of input, cached input, and output.
    pub image_input: u64,
    pub image_cache_read: u64,
    pub image_output: u64,
    /// Web searches the upstream ran (Anthropic `web_search_requests`,
    /// OpenAI Responses `web_search_call` items, Gemini
    /// `webSearchQueries`).
    pub web_searches: u64,
    /// Server-hosted fetches reported by the provider.
    pub web_fetches: u64,
    /// WebFetch tool calls issued to the client, not proof of success.
    pub client_web_fetches: u64,
    /// Processing the upstream reports having used.
    pub speed_tier: SpeedTier,
}

impl Usage {
    /// Total billable input tokens.
    pub fn total_input(&self) -> u64 {
        self.input + self.cache_read + self.cache_write
    }

    /// Total billable output tokens.
    pub fn total_output(&self) -> u64 {
        self.output + self.reasoning
    }

    /// Whether any token was counted.
    pub fn has_tokens(&self) -> bool {
        self.total_input() + self.total_output() > 0
    }

    /// Overlays `later` onto `self`, keeping fields `later` leaves at zero.
    /// Streams report usage in pieces (Anthropic sends input in
    /// `message_start` and output in `message_delta`), and later events
    /// carry cumulative totals.
    pub fn merge(&mut self, later: Self) {
        let pick = |a: u64, b: u64| if b != 0 { b } else { a };
        self.input = pick(self.input, later.input);
        self.cache_read = pick(self.cache_read, later.cache_read);
        self.cache_write = pick(self.cache_write, later.cache_write);
        self.cache_write_long = pick(self.cache_write_long, later.cache_write_long);
        self.speed_tier = later.speed_tier.or(self.speed_tier);
        self.output = pick(self.output, later.output);
        self.reasoning = pick(self.reasoning, later.reasoning);
        self.audio_input = pick(self.audio_input, later.audio_input);
        self.audio_cache_read = pick(self.audio_cache_read, later.audio_cache_read);
        self.audio_output = pick(self.audio_output, later.audio_output);
        self.image_input = pick(self.image_input, later.image_input);
        self.image_cache_read = pick(self.image_cache_read, later.image_cache_read);
        self.image_output = pick(self.image_output, later.image_output);
        self.web_searches = pick(self.web_searches, later.web_searches);
        self.web_fetches = pick(self.web_fetches, later.web_fetches);
        self.client_web_fetches = pick(self.client_web_fetches, later.client_web_fetches);
    }
}

#[derive(Deserialize, Default)]
struct OpenAiUsage {
    #[serde(default)]
    prompt_tokens: Option<u64>,
    #[serde(default)]
    completion_tokens: Option<u64>,
    #[serde(default)]
    input_tokens: Option<u64>,
    #[serde(default)]
    output_tokens: Option<u64>,
    #[serde(default)]
    prompt_tokens_details: Option<OpenAiInputDetails>,
    #[serde(default)]
    input_tokens_details: Option<OpenAiInputDetails>,
    #[serde(default)]
    completion_tokens_details: Option<OpenAiOutputDetails>,
    #[serde(default)]
    output_tokens_details: Option<OpenAiOutputDetails>,
    /// DeepSeek.
    #[serde(default)]
    prompt_cache_hit_tokens: Option<u64>,
}

#[derive(Deserialize, Default)]
struct OpenAiInputDetails {
    #[serde(default)]
    cached_tokens: Option<u64>,
    #[serde(default)]
    cache_write_tokens: Option<u64>,
    #[serde(default)]
    cache_write_tokens_details: Option<OpenAiCacheWriteDetails>,
    /// Audio in the prompt, cached or not.
    #[serde(default)]
    audio_tokens: Option<u64>,
    /// Realtime models split cached tokens by modality.
    #[serde(default)]
    cached_tokens_details: Option<OpenAiCachedDetails>,
}

#[derive(Deserialize, Default)]
struct OpenAiCachedDetails {
    #[serde(default)]
    audio_tokens: Option<u64>,
}

#[derive(Deserialize, Default)]
struct OpenAiCacheWriteDetails {
    #[serde(default)]
    ttl_12h_tokens: Option<u64>,
}

#[derive(Deserialize, Default)]
struct OpenAiOutputDetails {
    #[serde(default)]
    reasoning_tokens: Option<u64>,
    #[serde(default)]
    audio_tokens: Option<u64>,
}

impl OpenAiUsage {
    /// Chat Completions (`prompt_tokens`) and Responses (`input_tokens`)
    /// share this shape. Input includes cached tokens; output includes
    /// reasoning.
    fn normalize(self) -> Usage {
        let input_total = self.prompt_tokens.or(self.input_tokens).unwrap_or(0);
        let output_total = self.completion_tokens.or(self.output_tokens).unwrap_or(0);
        let in_d = self
            .prompt_tokens_details
            .or(self.input_tokens_details)
            .unwrap_or_default();
        let out_d = self
            .completion_tokens_details
            .or(self.output_tokens_details)
            .unwrap_or_default();
        let cache_read = in_d
            .cached_tokens
            .or(self.prompt_cache_hit_tokens)
            .unwrap_or(0);
        let cache_write = in_d.cache_write_tokens.unwrap_or(0);
        let cache_write_long = in_d
            .cache_write_tokens_details
            .and_then(|d| d.ttl_12h_tokens)
            .unwrap_or(0)
            .min(cache_write);
        let reasoning = out_d.reasoning_tokens.unwrap_or(0);
        let input = input_total.saturating_sub(cache_read + cache_write);
        let output = output_total.saturating_sub(reasoning);
        // Without a cached breakdown, cached tokens are taken to be text:
        // audio costs more, so this never bills less than the upstream.
        let audio_cache_read = in_d
            .cached_tokens_details
            .and_then(|d| d.audio_tokens)
            .unwrap_or(0)
            .min(cache_read);
        let audio_input = in_d
            .audio_tokens
            .unwrap_or(0)
            .saturating_sub(audio_cache_read)
            .min(input);
        Usage {
            input,
            cache_read,
            cache_write,
            cache_write_long,
            output,
            reasoning,
            audio_input,
            audio_cache_read,
            audio_output: out_d.audio_tokens.unwrap_or(0).min(output),
            web_searches: 0,
            speed_tier: SpeedTier::default(),
            ..Usage::default()
        }
    }
}

/// OpenAI states the tier it served at next to `usage`, not inside it,
/// and Responses lists web searches as `web_search_call` output items.
fn with_openai_tier(u: OpenAiUsage, service_tier: Option<&str>, output: &[ItemKind]) -> Usage {
    Usage {
        speed_tier: SpeedTier {
            service_tier: service_tier.and_then(ServiceTier::from_wire),
            fast: None,
        },
        web_searches: output
            .iter()
            .filter(|i| i.kind == "web_search_call")
            .count() as u64,
        ..u.normalize()
    }
}

/// A Responses output item, read only for its type.
#[derive(Deserialize)]
struct ItemKind {
    #[serde(rename = "type", default)]
    kind: String,
}

#[derive(Deserialize, Default)]
struct AnthropicUsage {
    #[serde(default)]
    input_tokens: Option<u64>,
    #[serde(default)]
    output_tokens: Option<u64>,
    #[serde(default)]
    cache_creation_input_tokens: Option<u64>,
    #[serde(default)]
    cache_read_input_tokens: Option<u64>,
    #[serde(default)]
    cache_creation: Option<AnthropicCacheCreation>,
    #[serde(default)]
    output_tokens_details: Option<AnthropicOutputDetails>,
    /// `standard` or `fast`. `usage.service_tier` (`standard`, `priority`,
    /// `batch`) is not read: Anthropic's priority tier is a capacity
    /// commitment, not a per-token price.
    #[serde(default)]
    speed: Option<String>,
    #[serde(default)]
    server_tool_use: Option<AnthropicServerTools>,
}

#[derive(Deserialize, Default)]
struct AnthropicServerTools {
    #[serde(default)]
    web_search_requests: Option<u64>,
    #[serde(default)]
    web_fetch_requests: Option<u64>,
}

#[derive(Deserialize, Default)]
struct AnthropicCacheCreation {
    #[serde(default)]
    ephemeral_1h_input_tokens: Option<u64>,
}

#[derive(Deserialize, Default)]
struct AnthropicOutputDetails {
    #[serde(default)]
    thinking_tokens: Option<u64>,
}

impl AnthropicUsage {
    /// Input already excludes cache; output includes thinking.
    fn normalize(self) -> Usage {
        let reasoning = self
            .output_tokens_details
            .and_then(|d| d.thinking_tokens)
            .unwrap_or(0);
        let cache_write = self.cache_creation_input_tokens.unwrap_or(0);
        let (web_searches, web_fetches) = self
            .server_tool_use
            .map(|t| {
                (
                    t.web_search_requests.unwrap_or(0),
                    t.web_fetch_requests.unwrap_or(0),
                )
            })
            .unwrap_or_default();
        Usage {
            input: self.input_tokens.unwrap_or(0),
            cache_read: self.cache_read_input_tokens.unwrap_or(0),
            cache_write,
            cache_write_long: self
                .cache_creation
                .and_then(|c| c.ephemeral_1h_input_tokens)
                .unwrap_or(0)
                .min(cache_write),
            speed_tier: SpeedTier {
                service_tier: None,
                fast: self.speed.as_deref().map(|s| s == "fast"),
            },
            output: self.output_tokens.unwrap_or(0).saturating_sub(reasoning),
            reasoning,
            web_searches,
            web_fetches,
            ..Usage::default()
        }
    }
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct GeminiUsage {
    #[serde(default)]
    prompt_token_count: Option<u64>,
    #[serde(default)]
    candidates_token_count: Option<u64>,
    #[serde(default)]
    cached_content_token_count: Option<u64>,
    #[serde(default)]
    thoughts_token_count: Option<u64>,
    #[serde(default)]
    tool_use_prompt_token_count: Option<u64>,
    #[serde(default)]
    service_tier: Option<String>,
    #[serde(default)]
    prompt_tokens_details: Option<Vec<GeminiModalityCount>>,
    #[serde(default)]
    cache_tokens_details: Option<Vec<GeminiModalityCount>>,
    #[serde(default)]
    candidates_tokens_details: Option<Vec<GeminiModalityCount>>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct GeminiModalityCount {
    #[serde(default)]
    modality: String,
    #[serde(default)]
    token_count: u64,
}

fn modality_count(details: Option<&[GeminiModalityCount]>, modality: &str) -> u64 {
    details
        .into_iter()
        .flatten()
        .filter(|d| d.modality == modality)
        .map(|d| d.token_count)
        .sum()
}

/// A Gemini candidate, read only for the searches its grounding ran.
#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct GeminiCandidate {
    #[serde(default)]
    grounding_metadata: Option<GeminiGrounding>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct GeminiGrounding {
    #[serde(default)]
    web_search_queries: Vec<serde::de::IgnoredAny>,
}

/// Web search queries the candidates' grounding ran.
fn gemini_searches(candidates: &[GeminiCandidate]) -> u64 {
    candidates
        .iter()
        .filter_map(|c| c.grounding_metadata.as_ref())
        .map(|g| g.web_search_queries.len() as u64)
        .sum()
}

impl GeminiUsage {
    /// Prompt includes cache; thoughts are reported separately from
    /// candidates; tool-use prompt tokens are extra input.
    fn normalize(self) -> Usage {
        let cache_read = self.cached_content_token_count.unwrap_or(0);
        let prompt =
            self.prompt_token_count.unwrap_or(0) + self.tool_use_prompt_token_count.unwrap_or(0);
        let input = prompt.saturating_sub(cache_read);
        let output = self.candidates_token_count.unwrap_or(0);
        let cached = self.cache_tokens_details.as_deref();
        let prompt = self.prompt_tokens_details.as_deref();
        let candidates = self.candidates_tokens_details.as_deref();
        let audio_cache_read = modality_count(cached, "AUDIO").min(cache_read);
        let image_cache_read = modality_count(cached, "IMAGE").min(cache_read);
        Usage {
            input,
            cache_read,
            cache_write: 0,
            cache_write_long: 0,
            output,
            reasoning: self.thoughts_token_count.unwrap_or(0),
            audio_input: modality_count(prompt, "AUDIO")
                .saturating_sub(audio_cache_read)
                .min(input),
            audio_cache_read,
            audio_output: modality_count(candidates, "AUDIO").min(output),
            image_input: modality_count(prompt, "IMAGE")
                .saturating_sub(image_cache_read)
                .min(input),
            image_cache_read,
            image_output: modality_count(candidates, "IMAGE").min(output),
            web_searches: 0,
            speed_tier: SpeedTier {
                service_tier: self
                    .service_tier
                    .as_deref()
                    .and_then(ServiceTier::from_wire),
                fast: None,
            },
            ..Usage::default()
        }
    }
}

/// Usage from a complete (non-streaming) response body.
///
/// Returns `None` when the body carries no usage or is not JSON.
pub fn response_usage(protocol: Protocol, body: &[u8]) -> Option<Usage> {
    match protocol {
        Protocol::OpenAiEmbeddings => {
            #[derive(Deserialize)]
            struct EmbeddingUsage {
                prompt_tokens: u64,
            }
            #[derive(Deserialize)]
            struct EmbeddingResponse {
                usage: EmbeddingUsage,
            }
            let usage = serde_json::from_slice::<EmbeddingResponse>(body)
                .ok()?
                .usage;
            Some(Usage {
                input: usage.prompt_tokens,
                ..Usage::default()
            })
        }
        Protocol::Rerank => None,
        Protocol::OpenAiChat | Protocol::OpenAiResponses => {
            #[derive(Deserialize)]
            struct R {
                usage: Option<OpenAiUsage>,
                service_tier: Option<String>,
                #[serde(default)]
                output: Vec<ItemKind>,
            }
            let r = serde_json::from_slice::<R>(body).ok()?;
            Some(with_openai_tier(
                r.usage?,
                r.service_tier.as_deref(),
                &r.output,
            ))
        }
        Protocol::Anthropic => {
            #[derive(Deserialize)]
            struct R {
                usage: Option<AnthropicUsage>,
                #[serde(default)]
                content: Vec<serde_json::Value>,
            }
            let r = serde_json::from_slice::<R>(body).ok()?;
            let mut usage = r.usage?.normalize();
            usage.client_web_fetches =
                r.content.iter().filter(|v| is_client_fetch(v)).count() as u64;
            Some(usage)
        }
        Protocol::Gemini => {
            #[derive(Deserialize)]
            #[serde(rename_all = "camelCase")]
            struct R {
                usage_metadata: Option<GeminiUsage>,
                #[serde(default)]
                candidates: Vec<GeminiCandidate>,
            }
            let r = serde_json::from_slice::<R>(body).ok()?;
            Some(Usage {
                web_searches: gemini_searches(&r.candidates),
                ..r.usage_metadata?.normalize()
            })
        }
    }
}

fn is_client_fetch(block: &serde_json::Value) -> bool {
    block.get("type").and_then(|v| v.as_str()) == Some("tool_use")
        && block
            .get("name")
            .and_then(|v| v.as_str())
            .is_some_and(|name| {
                name.eq_ignore_ascii_case("webfetch") || name.eq_ignore_ascii_case("web_fetch")
            })
}

/// Counts a client WebFetch call announced in an Anthropic stream event.
pub fn stream_client_web_fetch(protocol: Protocol, data: &[u8]) -> u64 {
    if protocol != Protocol::Anthropic
        || memchr::memmem::find(data, b"content_block_start").is_none()
    {
        return 0;
    }
    let Ok(event) = serde_json::from_slice::<serde_json::Value>(data) else {
        return 0;
    };
    u64::from(
        event.get("type").and_then(|v| v.as_str()) == Some("content_block_start")
            && event.get("content_block").is_some_and(is_client_fetch),
    )
}

/// Usage carried by one SSE `data:` payload, if any.
///
/// Called for every event of a stream, so it first rejects payloads that
/// cannot contain usage with a substring search, and only then parses the
/// few fields it needs.
pub fn stream_event_usage(protocol: Protocol, data: &[u8]) -> Option<Usage> {
    match protocol {
        Protocol::OpenAiEmbeddings | Protocol::Rerank => None,
        Protocol::OpenAiChat => {
            // Usage arrives once, in the final chunk; every other chunk has
            // `"usage":null` or no usage key at all.
            if memchr::memmem::find(data, b"\"usage\":{").is_none()
                && memchr::memmem::find(data, b"\"usage\": {").is_none()
            {
                return None;
            }
            #[derive(Deserialize)]
            struct C {
                usage: Option<OpenAiUsage>,
                service_tier: Option<String>,
            }
            let c = serde_json::from_slice::<C>(data).ok()?;
            Some(with_openai_tier(c.usage?, c.service_tier.as_deref(), &[]))
        }
        Protocol::OpenAiResponses => {
            // Final usage is on `response.completed` / `.incomplete` / `.failed`.
            memchr::memmem::find(data, b"\"usage\"")?;
            #[derive(Deserialize)]
            struct E {
                #[serde(rename = "type")]
                kind: String,
                response: Option<Resp>,
            }
            #[derive(Deserialize)]
            struct Resp {
                usage: Option<OpenAiUsage>,
                service_tier: Option<String>,
                #[serde(default)]
                output: Vec<ItemKind>,
            }
            let e: E = serde_json::from_slice(data).ok()?;
            if !matches!(
                e.kind.as_str(),
                "response.completed" | "response.incomplete" | "response.failed"
            ) {
                return None;
            }
            let r = e.response?;
            Some(with_openai_tier(
                r.usage?,
                r.service_tier.as_deref(),
                &r.output,
            ))
        }
        Protocol::Anthropic => {
            // `message_start.message.usage` has input and cache counters,
            // `message_delta.usage` has cumulative output.
            memchr::memmem::find(data, b"\"usage\"")?;
            #[derive(Deserialize)]
            struct E {
                #[serde(rename = "type")]
                kind: String,
                message: Option<M>,
                usage: Option<AnthropicUsage>,
            }
            #[derive(Deserialize)]
            struct M {
                usage: Option<AnthropicUsage>,
            }
            let e: E = serde_json::from_slice(data).ok()?;
            match e.kind.as_str() {
                "message_start" => e.message?.usage.map(AnthropicUsage::normalize),
                "message_delta" => e.usage.map(AnthropicUsage::normalize),
                _ => None,
            }
        }
        Protocol::Gemini => {
            // Every chunk may carry cumulative usage; the last one wins.
            // Grounding (the searches run) comes in a late chunk, which
            // may lack usage.
            let has_usage = memchr::memmem::find(data, b"\"usageMetadata\"").is_some();
            if !has_usage && memchr::memmem::find(data, b"\"groundingMetadata\"").is_none() {
                return None;
            }
            #[derive(Deserialize)]
            #[serde(rename_all = "camelCase")]
            struct C {
                usage_metadata: Option<GeminiUsage>,
                #[serde(default)]
                candidates: Vec<GeminiCandidate>,
            }
            let c = serde_json::from_slice::<C>(data).ok()?;
            Some(Usage {
                web_searches: gemini_searches(&c.candidates),
                ..c.usage_metadata
                    .map(GeminiUsage::normalize)
                    .unwrap_or_default()
            })
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::relay::*;

    #[test]
    fn openai_chat_usage_is_disjoint() {
        let body = br#"{"usage":{"prompt_tokens":100,"completion_tokens":50,"prompt_tokens_details":{"cached_tokens":30,"cache_write_tokens":10},"completion_tokens_details":{"reasoning_tokens":20}}}"#;
        let u = response_usage(Protocol::OpenAiChat, body).unwrap();
        assert_eq!(
            u,
            Usage {
                input: 60,
                cache_read: 30,
                cache_write: 10,
                output: 30,
                reasoning: 20,
                ..Usage::default()
            }
        );
        assert_eq!((u.total_input(), u.total_output()), (100, 50));
    }

    #[test]
    fn deepseek_cache_hits() {
        let body = br#"{"usage":{"prompt_tokens":100,"completion_tokens":5,"prompt_cache_hit_tokens":64}}"#;
        assert_eq!(
            response_usage(Protocol::OpenAiChat, body)
                .unwrap()
                .cache_read,
            64
        );
    }

    #[test]
    fn anthropic_usage_input_already_excludes_cache() {
        let body = br#"{"usage":{"input_tokens":100,"output_tokens":50,"cache_creation_input_tokens":1200,"cache_read_input_tokens":3400,"output_tokens_details":{"thinking_tokens":30}}}"#;
        let u = response_usage(Protocol::Anthropic, body).unwrap();
        assert_eq!(
            u,
            Usage {
                input: 100,
                cache_read: 3400,
                cache_write: 1200,
                output: 20,
                reasoning: 30,
                ..Usage::default()
            }
        );
    }

    #[test]
    fn long_cache_writes_are_split_out() {
        let anthropic = br#"{"usage":{"input_tokens":10,"output_tokens":5,"cache_creation_input_tokens":1000,"cache_creation":{"ephemeral_5m_input_tokens":600,"ephemeral_1h_input_tokens":400}}}"#;
        let u = response_usage(Protocol::Anthropic, anthropic).unwrap();
        assert_eq!((u.cache_write, u.cache_write_long), (1000, 400));
        // Streams: the split is in message_start and survives the delta.
        let mut s = stream_event_usage(
            Protocol::Anthropic,
            br#"{"type":"message_start","message":{"usage":{"input_tokens":10,"cache_creation_input_tokens":1000,"cache_creation":{"ephemeral_1h_input_tokens":400},"output_tokens":1}}}"#,
        )
        .unwrap();
        s.merge(
            stream_event_usage(
                Protocol::Anthropic,
                br#"{"type":"message_delta","usage":{"output_tokens":50}}"#,
            )
            .unwrap(),
        );
        assert_eq!(
            (s.cache_write, s.cache_write_long, s.output),
            (1000, 400, 50)
        );

        let responses = br#"{"usage":{"input_tokens":2000,"output_tokens":5,"input_tokens_details":{"cached_tokens":0,"cache_write_tokens":1500,"cache_write_tokens_details":{"ttl_30m_tokens":500,"ttl_12h_tokens":1000}}}}"#;
        let u = response_usage(Protocol::OpenAiResponses, responses).unwrap();
        assert_eq!(
            (u.input, u.cache_write, u.cache_write_long),
            (500, 1500, 1000)
        );
    }

    #[test]
    fn audio_and_searches_are_read() {
        let chat = br#"{"usage":{"prompt_tokens":1000,"completion_tokens":300,"prompt_tokens_details":{"cached_tokens":200,"audio_tokens":500},"completion_tokens_details":{"audio_tokens":250,"reasoning_tokens":0}}}"#;
        let u = response_usage(Protocol::OpenAiChat, chat).unwrap();
        // Cached tokens without a breakdown count as text, so all 500
        // audio tokens are in the uncached 800.
        assert_eq!(
            (
                u.input,
                u.audio_input,
                u.audio_cache_read,
                u.output,
                u.audio_output
            ),
            (800, 500, 0, 300, 250)
        );

        let responses = br#"{"usage":{"input_tokens":10,"output_tokens":5},"output":[{"type":"web_search_call"},{"type":"message"},{"type":"web_search_call"}]}"#;
        assert_eq!(
            response_usage(Protocol::OpenAiResponses, responses)
                .unwrap()
                .web_searches,
            2
        );
        let claude = br#"{"usage":{"input_tokens":10,"output_tokens":5,"server_tool_use":{"web_search_requests":3,"web_fetch_requests":1}}}"#;
        assert_eq!(
            response_usage(Protocol::Anthropic, claude)
                .unwrap()
                .web_searches,
            3
        );
        let gemini = br#"{"candidates":[{"groundingMetadata":{"webSearchQueries":["a","b"]}}],"usageMetadata":{"promptTokenCount":100,"candidatesTokenCount":5,"promptTokensDetails":[{"modality":"TEXT","tokenCount":40},{"modality":"AUDIO","tokenCount":60}]}}"#;
        let u = response_usage(Protocol::Gemini, gemini).unwrap();
        assert_eq!((u.web_searches, u.audio_input), (2, 60));

        // Streams: Gemini's grounding may come in a chunk without usage.
        let mut s = stream_event_usage(
            Protocol::Gemini,
            br#"{"usageMetadata":{"promptTokenCount":100,"candidatesTokenCount":1}}"#,
        )
        .unwrap();
        s.merge(
            stream_event_usage(
                Protocol::Gemini,
                br#"{"candidates":[{"groundingMetadata":{"webSearchQueries":["q"]}}]}"#,
            )
            .unwrap(),
        );
        assert_eq!((s.input, s.web_searches), (100, 1));
    }

    #[test]
    fn gemini_usage_thoughts_are_extra() {
        let body = br#"{"usageMetadata":{"promptTokenCount":1200,"candidatesTokenCount":30,"cachedContentTokenCount":1000,"thoughtsTokenCount":100}}"#;
        let u = response_usage(Protocol::Gemini, body).unwrap();
        assert_eq!(
            u,
            Usage {
                input: 200,
                cache_read: 1000,
                cache_write: 0,
                output: 30,
                reasoning: 100,
                ..Usage::default()
            }
        );
    }

    #[test]
    fn stream_usage_openai_chat_only_final_chunk() {
        let mid = br#"{"choices":[{"delta":{"content":"hi"}}],"usage":null}"#;
        assert_eq!(stream_event_usage(Protocol::OpenAiChat, mid), None);
        let last = br#"{"choices":[],"usage":{"prompt_tokens":19,"completion_tokens":10,"total_tokens":29}}"#;
        assert_eq!(
            stream_event_usage(Protocol::OpenAiChat, last)
                .unwrap()
                .output,
            10
        );
    }

    #[test]
    fn stream_usage_anthropic_merges_start_and_delta() {
        let start = br#"{"type":"message_start","message":{"id":"m","usage":{"input_tokens":10,"cache_read_input_tokens":5,"output_tokens":1}}}"#;
        let delta = br#"{"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":42}}"#;
        let ping = br#"{"type":"ping"}"#;
        let mut u = stream_event_usage(Protocol::Anthropic, start).unwrap();
        assert_eq!(stream_event_usage(Protocol::Anthropic, ping), None);
        u.merge(stream_event_usage(Protocol::Anthropic, delta).unwrap());
        assert_eq!(
            u,
            Usage {
                input: 10,
                cache_read: 5,
                cache_write: 0,
                output: 42,
                reasoning: 0,
                ..Usage::default()
            }
        );
    }

    #[test]
    fn stream_usage_responses_only_terminal_events() {
        let created = br#"{"type":"response.created","response":{"id":"r","usage":null},"sequence_number":0}"#;
        assert_eq!(stream_event_usage(Protocol::OpenAiResponses, created), None);
        let done = br#"{"type":"response.completed","response":{"id":"r","usage":{"input_tokens":81,"output_tokens":1035,"input_tokens_details":{"cached_tokens":0},"output_tokens_details":{"reasoning_tokens":832}}},"sequence_number":9}"#;
        let u = stream_event_usage(Protocol::OpenAiResponses, done).unwrap();
        assert_eq!((u.input, u.output, u.reasoning), (81, 203, 832));
    }

    #[test]
    fn stream_usage_gemini_last_chunk_wins() {
        let a =
            br#"{"candidates":[],"usageMetadata":{"promptTokenCount":20,"totalTokenCount":20}}"#;
        let b = br#"{"candidates":[],"usageMetadata":{"promptTokenCount":20,"candidatesTokenCount":5,"thoughtsTokenCount":20}}"#;
        let mut u = stream_event_usage(Protocol::Gemini, a).unwrap();
        u.merge(stream_event_usage(Protocol::Gemini, b).unwrap());
        assert_eq!(
            u,
            Usage {
                input: 20,
                cache_read: 0,
                cache_write: 0,
                output: 5,
                reasoning: 20,
                ..Usage::default()
            }
        );
    }
}
