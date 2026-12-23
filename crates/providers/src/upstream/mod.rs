//! Where a request goes and how it proves who it is: the upstream URL,
//! the credential a key holds, and the authentication it needs.
//!
//! Most vendors take the protocol's standard path under the upstream's
//! base URL and a static key header. Cloud platforms differ:
//!
//! - **Azure** (Azure OpenAI, Claude in Microsoft Foundry): the v1 API,
//!   `{resource}/openai/v1/...` and `{resource}/anthropic/v1/messages`,
//!   the key in `api-key` / `x-api-key`. The model is the deployment name,
//!   in the body as usual. No `api-version`, no `/deployments/{name}` URL.
//! - **Bedrock**: its native Anthropic Messages and OpenAI-compatible
//!   endpoints on `bedrock-runtime` or `bedrock-mantle`, with a Bedrock
//!   API key or an IAM access key signed with SigV4. The model id
//!   (`us.anthropic.claude-…`) is in the body. The region comes from the
//!   endpoint's host name.
//! - **Vertex AI**: Gemini, Claude (`rawPredict`) and the OpenAI-compatible
//!   endpoint under `projects/{p}/locations/{l}`, with a service account
//!   (an OAuth token the caller obtains, see [`ServiceAccount`]) or an
//!   express-mode API key (Gemini only). The location comes from the host
//!   name, the project from the service account; a base URL that names
//!   `/projects/{p}/locations/{l}` overrides both.
//!
//! The caller does the I/O (fetching OAuth tokens); everything here is
//! pure, so it is tested without a network.

use fastllm_protocol::relay::Protocol;
use serde_json::value::RawValue;

use crate::Provider;

mod bedrock;
mod conversation;
mod credential;
mod vertex;

pub use bedrock::sign_aws;
use bedrock::{bedrock, check_region};
pub use conversation::{OfficialConversation, official_conversation};
use credential::service_account;
pub use credential::{AwsKey, Credential, ServiceAccount, parse_token_response, split_keys};
use vertex::vertex_url;

/// Vertex AI wants this in the body of a Claude request, instead of
/// `model` (the model is in the URL).
const VERTEX_ANTHROPIC_VERSION: &str = "vertex-2023-10-16";

/// A Moonshot Open Platform root, only for documented official base URLs.
/// Restricting this to exact HTTPS URLs keeps custom relays on their configured protocol.
#[must_use]
pub fn moonshot_official_root(base_url: &str) -> Option<&'static str> {
    match base_url.trim_end_matches('/') {
        "https://api.moonshot.cn"
        | "https://api.moonshot.cn/v1"
        | "https://api.moonshot.cn/anthropic"
        | "https://api.moonshot.cn/anthropic/v1" => Some("https://api.moonshot.cn"),
        "https://api.moonshot.ai"
        | "https://api.moonshot.ai/v1"
        | "https://api.moonshot.ai/anthropic"
        | "https://api.moonshot.ai/anthropic/v1" => Some("https://api.moonshot.ai"),
        _ => None,
    }
}

/// Whether the base is one of DeepSeek's official conversation endpoints.
#[must_use]
pub fn deepseek_official_base(base_url: &str) -> bool {
    matches!(
        base_url.trim_end_matches('/'),
        "https://api.deepseek.com"
            | "https://api.deepseek.com/v1"
            | "https://api.deepseek.com/anthropic"
            | "https://api.deepseek.com/anthropic/v1"
    )
}

/// Why an upstream's configuration or key cannot be used.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct SetupError(String);

impl SetupError {
    fn new(m: impl Into<String>) -> Self {
        Self(m.into())
    }
}

/// How a request proves who it is.
#[derive(Debug)]
pub enum Auth<'a> {
    /// Static headers.
    Headers(Vec<(&'static str, String)>),
    /// Sign the request with SigV4 for `service` in `region`.
    SigV4 {
        key: &'a AwsKey,
        service: &'static str,
        region: String,
    },
    /// `Authorization: Bearer` with a token for this service account.
    GoogleToken(&'a ServiceAccount),
}

impl Provider {
    /// Parses an upstream key for this provider.
    ///
    /// # Errors
    /// Fails when the key is not in a form the provider accepts.
    pub fn credential(self, secret: &str) -> Result<Credential, SetupError> {
        let secret = secret.trim();
        match self {
            Self::Bedrock if secret.contains('|') => {
                let parts: Vec<&str> = secret.split('|').map(str::trim).collect();
                let (id, key, region) = match parts.as_slice() {
                    [id, key] => (*id, *key, None),
                    [id, key, region] => (*id, *key, Some(*region)),
                    _ => {
                        return Err(SetupError::new(
                            "an AWS key is ACCESS_KEY_ID|SECRET_ACCESS_KEY, optionally |REGION",
                        ));
                    }
                };
                if id.is_empty() || key.is_empty() {
                    return Err(SetupError::new("the AWS access key id or secret is empty"));
                }
                if let Some(r) = region {
                    check_region(r)?;
                }
                Ok(Credential::Aws(AwsKey {
                    access_key_id: id.into(),
                    secret_access_key: key.into(),
                    region: region.map(str::to_owned),
                }))
            }
            Self::Vertex if secret.starts_with('{') => service_account(secret)
                .map(Box::new)
                .map(Credential::Google),
            _ => Ok(Credential::Key(secret.to_owned())),
        }
    }

    /// Checks that an upstream of this provider can be reached at `base_url`
    /// over `protocol` with `secret`, without sending anything.
    ///
    /// # Errors
    /// Says what is wrong, for the person configuring the upstream.
    pub fn check(self, base_url: &str, protocol: Protocol, secret: &str) -> Result<(), SetupError> {
        let cred = self.credential(secret)?;
        self.url(base_url, protocol, "model", false, &cred)?;
        self.auth(base_url, protocol, &cred)?;
        Ok(())
    }

    /// The URL of a request for `model` over `protocol`.
    ///
    /// # Errors
    /// Fails when the base URL or the key lacks something the provider
    /// needs in the URL (a Vertex location or project).
    pub fn url(
        self,
        base_url: &str,
        protocol: Protocol,
        model: &str,
        stream: bool,
        cred: &Credential,
    ) -> Result<String, SetupError> {
        let base = base_url.trim_end_matches('/');
        let official_root = match self {
            Self::Generic => moonshot_official_root(base),
            Self::DeepSeek if deepseek_official_base(base) => Some("https://api.deepseek.com"),
            _ => None,
        };
        if let Some(root) = official_root {
            return Ok(match protocol {
                Protocol::Anthropic => format!("{root}/anthropic/v1/messages"),
                Protocol::OpenAiChat => format!("{root}/v1/chat/completions"),
                Protocol::OpenAiResponses => format!("{root}/v1/responses"),
                _ => standard_url(base, protocol, model, stream),
            });
        }
        if self == Self::Generic
            && let Some(conversation) = official_conversation(base)
            && let Some(wire_base) = conversation.base_for(protocol)
        {
            return Ok(standard_url(&wire_base, protocol, model, stream));
        }
        match self {
            Self::Generic | Self::DeepSeek | Self::Fastllm | Self::TokenSpeed => {
                Ok(standard_url(base, protocol, model, stream))
            }
            Self::Azure => {
                let root = strip_suffixes(
                    base,
                    &["/openai/v1", "/openai", "/anthropic/v1", "/anthropic"],
                );
                Ok(match protocol {
                    Protocol::OpenAiChat => format!("{root}/openai/v1/chat/completions"),
                    Protocol::OpenAiResponses => format!("{root}/openai/v1/responses"),
                    Protocol::Anthropic => format!("{root}/anthropic/v1/messages"),
                    _ => return Err(unsupported(self, protocol)),
                })
            }
            Self::Bedrock => {
                let ep = bedrock(base)?;
                Ok(match protocol {
                    Protocol::Anthropic => format!("{}/anthropic/v1/messages", ep.root),
                    Protocol::OpenAiChat => format!("{}/chat/completions", ep.openai),
                    Protocol::OpenAiResponses => format!("{}/responses", ep.openai),
                    _ => return Err(unsupported(self, protocol)),
                })
            }
            Self::Vertex => vertex_url(base, protocol, model, stream, cred),
        }
    }

    /// URL of a model listing that checks a key without spending tokens;
    /// `None` when the upstream has none.
    #[must_use]
    pub fn models_url(self, base_url: &str, protocol: Protocol) -> Option<String> {
        let base = base_url.trim_end_matches('/');
        if self == Self::Generic
            && matches!(
                protocol,
                Protocol::OpenAiChat | Protocol::OpenAiResponses | Protocol::Anthropic
            )
            && let Some(root) = moonshot_official_root(base)
        {
            return Some(format!("{root}/v1/models"));
        }
        match self {
            Self::Generic | Self::DeepSeek | Self::TokenSpeed => {
                Some(standard_models_url(base, protocol))
            }
            Self::Fastllm => {
                let url = standard_models_url(base, protocol);
                if protocol == Protocol::Gemini {
                    Some(url)
                } else {
                    Some(format!("{url}?protocol={}", protocol.as_str()))
                }
            }
            Self::Azure => {
                let root = strip_suffixes(
                    base,
                    &["/openai/v1", "/openai", "/anthropic/v1", "/anthropic"],
                );
                // The resource's model list answers with the same key.
                Some(format!("{root}/openai/v1/models"))
            }
            // Only `bedrock-mantle` implements the OpenAI model list.
            Self::Bedrock => bedrock(base)
                .ok()
                .filter(|ep| ep.service == "bedrock-mantle")
                .map(|ep| format!("{}/models", ep.openai)),
            Self::Vertex => None,
        }
    }

    /// How a request over `protocol` with `cred` authenticates.
    ///
    /// # Errors
    /// Fails when the key cannot be used this way (an express-mode Vertex
    /// key for Claude, a SigV4 key without a region).
    pub fn auth<'a>(
        self,
        base_url: &str,
        protocol: Protocol,
        cred: &'a Credential,
    ) -> Result<Auth<'a>, SetupError> {
        match (self, cred) {
            (Self::Generic, Credential::Key(k))
                if protocol == Protocol::Anthropic
                    && moonshot_official_root(base_url).is_some() =>
            {
                Ok(Auth::Headers(vec![
                    ("authorization", format!("Bearer {k}")),
                    ("anthropic-version", "2023-06-01".into()),
                ]))
            }
            (Self::Bedrock, Credential::Aws(key)) => {
                let ep = bedrock(base_url.trim_end_matches('/'))?;
                let region = match (&key.region, ep.region) {
                    (Some(r), _) => r.clone(),
                    (None, Some(r)) => r,
                    (None, None) => {
                        return Err(SetupError::new(
                            "cannot tell the AWS region from the base URL; use a regional \
                             endpoint such as https://bedrock-runtime.us-east-1.amazonaws.com, \
                             or add it to the key: ACCESS_KEY_ID|SECRET|REGION",
                        ));
                    }
                };
                Ok(Auth::SigV4 {
                    key,
                    service: ep.service,
                    region,
                })
            }
            (Self::Vertex, Credential::Google(sa)) => Ok(Auth::GoogleToken(sa)),
            (Self::Vertex, Credential::Key(k)) => {
                if protocol != Protocol::Gemini {
                    return Err(SetupError::new(
                        "a Vertex AI API key (express mode) serves Gemini only; use a service \
                         account key file for Claude and the OpenAI-compatible endpoint",
                    ));
                }
                Ok(Auth::Headers(vec![("x-goog-api-key", k.clone())]))
            }
            (Self::Azure, Credential::Key(k)) => Ok(Auth::Headers(match protocol {
                Protocol::Anthropic => vec![
                    ("x-api-key", k.clone()),
                    ("anthropic-version", "2023-06-01".into()),
                ],
                _ => vec![("api-key", k.clone())],
            })),
            (Self::TokenSpeed, Credential::Key(k)) if protocol == Protocol::Anthropic => {
                Ok(Auth::Headers(vec![
                    ("authorization", format!("Bearer {k}")),
                    ("anthropic-version", "2023-06-01".into()),
                ]))
            }
            (_, Credential::Key(k)) => Ok(Auth::Headers(standard_headers(protocol, k))),
            (_, Credential::Aws(_) | Credential::Google(_)) => Err(SetupError::new(format!(
                "provider `{}` takes a plain API key",
                self.as_str()
            ))),
        }
    }

    /// The body to send, from the one encoded for `protocol`. Only Claude
    /// on Vertex differs: no `model`, an `anthropic_version` instead.
    ///
    /// # Errors
    /// Fails when `body` is not a JSON object.
    pub fn adapt_body(
        self,
        protocol: Protocol,
        body: &[u8],
    ) -> Result<Option<Vec<u8>>, SetupError> {
        if !(self == Self::Vertex && protocol == Protocol::Anthropic) {
            return Ok(None);
        }
        #[derive(serde::Deserialize)]
        struct Has<'a> {
            #[serde(borrow, default)]
            anthropic_version: Option<&'a RawValue>,
        }
        let has: Has<'_> =
            serde_json::from_slice(body).map_err(|e| SetupError::new(e.to_string()))?;
        let version = serde_json::value::to_raw_value(VERTEX_ANTHROPIC_VERSION)
            .map_err(|e| SetupError::new(e.to_string()))?;
        let replace: Vec<(&str, &RawValue)> = if has.anthropic_version.is_some() {
            Vec::new()
        } else {
            vec![("anthropic_version", &version)]
        };
        fastllm_protocol::relay::edit_top_level(body, &replace, &["model"])
            .map(Some)
            .map_err(|e| SetupError::new(e.to_string()))
    }
}

/// Headers of a plain key for the protocol's original vendor.
fn standard_headers(protocol: Protocol, key: &str) -> Vec<(&'static str, String)> {
    match protocol {
        Protocol::OpenAiChat
        | Protocol::OpenAiResponses
        | Protocol::OpenAiEmbeddings
        | Protocol::Rerank => {
            vec![("authorization", format!("Bearer {key}"))]
        }
        Protocol::Anthropic => vec![
            ("x-api-key", key.to_owned()),
            ("anthropic-version", "2023-06-01".into()),
        ],
        Protocol::Gemini => vec![("x-goog-api-key", key.to_owned())],
    }
}

fn unsupported(p: Provider, protocol: Protocol) -> SetupError {
    SetupError::new(format!(
        "provider `{}` does not serve the `{}` protocol",
        p.as_str(),
        protocol.as_str()
    ))
}

/// The path of an absolute URL, without query: `https://h/a/b` -> `/a/b`.
fn path_of(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let path = rest.find('/').map_or("", |i| &rest[i..]);
    path.split(['?', '#']).next().unwrap_or("")
}

/// The host of an absolute URL, lowercase, without port.
fn host_of(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    let host = if host.starts_with('[') {
        host.split_inclusive(']').next().unwrap_or(host)
    } else {
        host.split(':').next().unwrap_or(host)
    };
    host.to_ascii_lowercase()
}

/// Whether the base URL already ends in an API version (`/v1`, `/v4`,
/// `/v1beta`, `/api/v3`): then the version is not added again. OpenAI-
/// style SDKs take base URLs this way, and some vendors' versions are
/// not `v1` (Zhipu `v4`, Volcengine Ark `v3`, Baidu Qianfan `v2`).
fn versioned(base: &str) -> bool {
    let last = path_of(base).rsplit('/').next().unwrap_or("");
    let Some(rest) = last.strip_prefix('v') else {
        return false;
    };
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    if digits == 0 {
        return false;
    }
    let tail = &rest[digits..];
    tail.is_empty()
        || ["alpha", "beta"].iter().any(|t| {
            tail.strip_prefix(t)
                .is_some_and(|n| n.bytes().all(|b| b.is_ascii_digit()))
        })
}

fn standard_url(base: &str, protocol: Protocol, model: &str, stream: bool) -> String {
    let v = versioned(base);
    let pre = |default: &str| {
        if v {
            base.to_owned()
        } else {
            format!("{base}/{default}")
        }
    };
    match protocol {
        Protocol::OpenAiChat => format!("{}/chat/completions", pre("v1")),
        Protocol::OpenAiResponses => format!("{}/responses", pre("v1")),
        Protocol::OpenAiEmbeddings => format!("{}/embeddings", pre("v1")),
        Protocol::Rerank => format!("{}/rerank", pre("v1")),
        Protocol::Anthropic => format!("{}/messages", pre("v1")),
        Protocol::Gemini if stream => {
            format!(
                "{}/models/{model}:streamGenerateContent?alt=sse",
                pre("v1beta")
            )
        }
        Protocol::Gemini => format!("{}/models/{model}:generateContent", pre("v1beta")),
    }
}

fn standard_models_url(base: &str, protocol: Protocol) -> String {
    let default = if protocol == Protocol::Gemini {
        "v1beta"
    } else {
        "v1"
    };
    if versioned(base) {
        format!("{base}/models")
    } else {
        format!("{base}/{default}/models")
    }
}

fn strip_suffixes<'a>(base: &'a str, suffixes: &[&str]) -> &'a str {
    suffixes
        .iter()
        .find_map(|s| base.strip_suffix(s))
        .unwrap_or(base)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    pub(super) fn key(s: &str) -> Credential {
        Credential::Key(s.into())
    }

    #[test]
    fn moonshot_official_endpoints_and_bearer_auth_follow_wire_protocol() {
        for root in ["https://api.moonshot.cn", "https://api.moonshot.ai"] {
            for suffix in ["", "/", "/v1", "/anthropic", "/anthropic/v1"] {
                let base = format!("{root}{suffix}");
                for (protocol, path) in [
                    (Protocol::OpenAiChat, "/v1/chat/completions"),
                    (Protocol::OpenAiResponses, "/v1/responses"),
                    (Protocol::Anthropic, "/anthropic/v1/messages"),
                ] {
                    assert_eq!(
                        Provider::Generic
                            .url(&base, protocol, "m", false, &key("k"))
                            .unwrap(),
                        format!("{root}{path}")
                    );
                    assert_eq!(
                        Provider::Generic.models_url(&base, protocol),
                        Some(format!("{root}/v1/models"))
                    );
                    let Auth::Headers(headers) =
                        Provider::Generic.auth(&base, protocol, &key("k")).unwrap()
                    else {
                        panic!("expected headers")
                    };
                    assert!(headers.contains(&("authorization", "Bearer k".into())));
                    assert!(!headers.iter().any(|(name, _)| *name == "x-api-key"));
                }
            }
        }
        for other in [
            "https://api.moonshot.cn.example.com",
            "http://api.moonshot.cn",
            "https://api.moonshot.cn/proxy",
        ] {
            assert_eq!(moonshot_official_root(other), None);
            let Auth::Headers(headers) = Provider::Generic
                .auth(other, Protocol::Anthropic, &key("k"))
                .unwrap()
            else {
                panic!("expected headers")
            };
            assert!(headers.contains(&("x-api-key", "k".into())));
        }
    }

    #[test]
    fn official_zhipu_and_minimax_urls_keep_site_and_key_family() {
        for (base, protocol, expected) in [
            (
                "https://open.bigmodel.cn/api/paas/v4",
                Protocol::OpenAiResponses,
                "https://open.bigmodel.cn/api/v1/responses",
            ),
            (
                "https://api.z.ai/api/coding/paas/v4/",
                Protocol::Anthropic,
                "https://api.z.ai/api/anthropic/v1/messages",
            ),
            (
                "https://api.z.ai/api/coding/paas/v4",
                Protocol::OpenAiChat,
                "https://api.z.ai/api/coding/paas/v4/chat/completions",
            ),
            (
                "https://api.minimax.cn/anthropic/v1",
                Protocol::OpenAiResponses,
                "https://api.minimax.cn/v1/responses",
            ),
            (
                "https://api-us.minimax.io/v1",
                Protocol::Anthropic,
                "https://api-us.minimax.io/anthropic/v1/messages",
            ),
            (
                "https://api.minimax.cn.proxy.example/anthropic",
                Protocol::OpenAiResponses,
                "https://api.minimax.cn.proxy.example/anthropic/v1/responses",
            ),
        ] {
            assert_eq!(
                Provider::Generic
                    .url(base, protocol, "model", true, &key("k"))
                    .unwrap(),
                expected
            );
        }
        let shared = official_conversation("https://open.bigmodel.cn/api/v1").unwrap();
        assert!(!shared.supports(Protocol::OpenAiChat));
        assert!(!shared.supports_web_search(Protocol::Anthropic));
        let minimax = official_conversation("https://api.minimax.io/v1").unwrap();
        assert!(minimax.supports_web_search(Protocol::Anthropic));
        assert!(!minimax.supports_web_search(Protocol::OpenAiChat));
    }

    #[test]
    fn deepseek_official_urls_follow_the_requested_protocol() {
        for base in [
            "https://api.deepseek.com",
            "https://api.deepseek.com/v1/",
            "https://api.deepseek.com/anthropic",
            "https://api.deepseek.com/anthropic/v1",
        ] {
            let url = |protocol| {
                Provider::DeepSeek
                    .url(base, protocol, "m", false, &key("k"))
                    .unwrap()
            };
            assert_eq!(
                url(Protocol::Anthropic),
                "https://api.deepseek.com/anthropic/v1/messages"
            );
            assert_eq!(
                url(Protocol::OpenAiChat),
                "https://api.deepseek.com/v1/chat/completions"
            );
            assert_eq!(
                url(Protocol::OpenAiResponses),
                "https://api.deepseek.com/v1/responses"
            );
        }
        assert_eq!(
            Provider::DeepSeek
                .url(
                    "https://proxy.example",
                    Protocol::Anthropic,
                    "m",
                    false,
                    &key("k")
                )
                .unwrap(),
            "https://proxy.example/v1/messages"
        );
    }

    #[test]
    fn generic_urls_add_the_version_unless_the_base_has_one() {
        let url = |base, p| {
            Provider::Generic
                .url(base, p, "m", false, &key("k"))
                .unwrap()
        };
        assert_eq!(
            url("https://api.openai.com", Protocol::OpenAiChat),
            "https://api.openai.com/v1/chat/completions"
        );
        assert_eq!(
            url("https://api.openai.com/v1/", Protocol::OpenAiChat),
            "https://api.openai.com/v1/chat/completions"
        );
        assert_eq!(
            url("https://open.bigmodel.cn/api/paas/v4", Protocol::OpenAiChat),
            "https://open.bigmodel.cn/api/paas/v4/chat/completions"
        );
        assert_eq!(
            url(
                "https://ark.cn-beijing.volces.com/api/v3",
                Protocol::OpenAiResponses
            ),
            "https://ark.cn-beijing.volces.com/api/v3/responses"
        );
        assert_eq!(
            url("https://api.groq.com/openai", Protocol::OpenAiChat),
            "https://api.groq.com/openai/v1/chat/completions"
        );
        assert_eq!(
            url("https://x.dev/v1beta", Protocol::Gemini),
            "https://x.dev/v1beta/models/m:generateContent"
        );
        assert_eq!(
            url("https://x.dev/vision", Protocol::Anthropic),
            "https://x.dev/vision/v1/messages"
        );
        assert_eq!(
            Provider::Generic
                .models_url("https://api.deepseek.com", Protocol::OpenAiChat)
                .unwrap(),
            "https://api.deepseek.com/v1/models"
        );
        assert_eq!(
            Provider::Generic
                .models_url("https://open.bigmodel.cn/api/paas/v4", Protocol::OpenAiChat)
                .unwrap(),
            "https://open.bigmodel.cn/api/paas/v4/models"
        );
    }

    #[test]
    fn tokenspeed_uses_bearer_auth_for_messages_and_model_listing() {
        let base = "http://localhost:8000";
        let provider = Provider::TokenSpeed;
        let credential = key("test-key");
        assert_eq!(
            provider
                .url(base, Protocol::Anthropic, "m", false, &credential)
                .unwrap(),
            "http://localhost:8000/v1/messages"
        );
        assert_eq!(
            provider.models_url(base, Protocol::Anthropic).as_deref(),
            Some("http://localhost:8000/v1/models")
        );
        let Auth::Headers(headers) = provider
            .auth(base, Protocol::Anthropic, &credential)
            .unwrap()
        else {
            panic!("expected headers for a TokenSpeed API key");
        };
        assert_eq!(
            headers,
            vec![
                ("authorization", "Bearer test-key".into()),
                ("anthropic-version", "2023-06-01".into()),
            ]
        );
    }

    #[test]
    fn azure_uses_the_v1_api() {
        let url = |base, p| {
            Provider::Azure
                .url(base, p, "my-deploy", false, &key("k"))
                .unwrap()
        };
        let r = "https://r.openai.azure.com";
        assert_eq!(
            url(r, Protocol::OpenAiChat),
            "https://r.openai.azure.com/openai/v1/chat/completions"
        );
        assert_eq!(
            url(
                "https://r.openai.azure.com/openai/v1/",
                Protocol::OpenAiResponses
            ),
            "https://r.openai.azure.com/openai/v1/responses"
        );
        assert_eq!(
            url(
                "https://r.services.ai.azure.com/anthropic",
                Protocol::Anthropic
            ),
            "https://r.services.ai.azure.com/anthropic/v1/messages"
        );
        assert!(
            Provider::Azure
                .url(r, Protocol::Gemini, "m", false, &key("k"))
                .is_err()
        );
        let Auth::Headers(h) = Provider::Azure
            .auth(r, Protocol::OpenAiChat, &key("k"))
            .unwrap()
        else {
            panic!()
        };
        assert_eq!(h, vec![("api-key", "k".to_owned())]);
    }

    #[test]
    fn bedrock_endpoints_and_keys() {
        let rt = "https://bedrock-runtime.us-east-1.amazonaws.com";
        let mantle = "https://bedrock-mantle.eu-west-1.api.aws";
        let url = |base, p| {
            Provider::Bedrock
                .url(base, p, "m", true, &key("k"))
                .unwrap()
        };
        assert_eq!(
            url(rt, Protocol::Anthropic),
            format!("{rt}/anthropic/v1/messages")
        );
        assert_eq!(
            url(rt, Protocol::OpenAiChat),
            format!("{rt}/openai/v1/chat/completions")
        );
        assert_eq!(
            url(mantle, Protocol::OpenAiResponses),
            format!("{mantle}/v1/responses")
        );
        assert_eq!(
            url(&format!("{mantle}/openai/v1"), Protocol::OpenAiChat),
            format!("{mantle}/openai/v1/chat/completions")
        );
        assert_eq!(Provider::Bedrock.models_url(rt, Protocol::OpenAiChat), None);
        assert_eq!(
            Provider::Bedrock
                .models_url(mantle, Protocol::OpenAiChat)
                .unwrap(),
            format!("{mantle}/v1/models")
        );

        // A Bedrock API key is a bearer token.
        let Auth::Headers(h) = Provider::Bedrock
            .auth(rt, Protocol::OpenAiChat, &key("ABSKxyz"))
            .unwrap()
        else {
            panic!()
        };
        assert_eq!(h[0], ("authorization", "Bearer ABSKxyz".to_owned()));

        let aws = Provider::Bedrock.credential("AKIDEXAMPLE|secret").unwrap();
        let Auth::SigV4 {
            service, region, ..
        } = Provider::Bedrock
            .auth(rt, Protocol::Anthropic, &aws)
            .unwrap()
        else {
            panic!()
        };
        assert_eq!((service, region.as_str()), ("bedrock", "us-east-1"));
        let Auth::SigV4 {
            service, region, ..
        } = Provider::Bedrock
            .auth(mantle, Protocol::Anthropic, &aws)
            .unwrap()
        else {
            panic!()
        };
        assert_eq!((service, region.as_str()), ("bedrock-mantle", "eu-west-1"));
        // A VPC endpoint's name still carries the region.
        let vpce = "https://vpce-0abc.bedrock-runtime.ap-northeast-1.vpce.amazonaws.com";
        let Auth::SigV4 { region, .. } = Provider::Bedrock
            .auth(vpce, Protocol::Anthropic, &aws)
            .unwrap()
        else {
            panic!()
        };
        assert_eq!(region, "ap-northeast-1");
        // Elsewhere the key must name it.
        assert!(
            Provider::Bedrock
                .auth("http://127.0.0.1:9", Protocol::Anthropic, &aws)
                .is_err()
        );
        let with_region = Provider::Bedrock
            .credential("AKID|secret|us-west-2")
            .unwrap();
        let Auth::SigV4 { region, .. } = Provider::Bedrock
            .auth("http://127.0.0.1:9", Protocol::Anthropic, &with_region)
            .unwrap()
        else {
            panic!()
        };
        assert_eq!(region, "us-west-2");
        assert!(Provider::Bedrock.credential("a|b|c|d").is_err());
        assert!(Provider::Bedrock.credential("a|b|US EAST").is_err());
        assert!(
            format!("{aws:?}").contains("AKIDEXAMPLE") && !format!("{aws:?}").contains("secret")
        );
    }

    #[test]
    fn claude_on_vertex_takes_the_version_instead_of_the_model() {
        let out = Provider::Vertex
            .adapt_body(
                Protocol::Anthropic,
                br#"{"model":"claude-x","max_tokens":5,"messages":[]}"#,
            )
            .unwrap()
            .unwrap();
        assert_eq!(
            std::str::from_utf8(&out).unwrap(),
            r#"{"max_tokens":5,"messages":[],"anthropic_version":"vertex-2023-10-16"}"#
        );
        assert!(
            Provider::Vertex
                .adapt_body(Protocol::Gemini, b"{}")
                .unwrap()
                .is_none()
        );
        assert!(
            Provider::Bedrock
                .adapt_body(Protocol::Anthropic, b"{}")
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn checks_report_what_is_wrong() {
        assert!(
            Provider::Vertex
                .check(
                    "https://aiplatform.googleapis.com",
                    Protocol::Anthropic,
                    "AQ.k"
                )
                .is_err()
        );
        assert!(
            Provider::Vertex
                .check(
                    "https://aiplatform.googleapis.com",
                    Protocol::Gemini,
                    "AQ.k"
                )
                .is_ok()
        );
        assert!(
            Provider::Azure
                .check("https://r.openai.azure.com", Protocol::Gemini, "k")
                .is_err()
        );
        assert!(
            Provider::Generic
                .check("https://api.openai.com", Protocol::OpenAiChat, "k")
                .is_ok()
        );
    }
}
