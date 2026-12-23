//! Documented conversation endpoints for vendors with multiple wire protocols.

use fastllm_protocol::relay::Protocol;

/// The site and endpoint family selected by an official base URL.
#[derive(Debug, Clone, Copy)]
pub struct OfficialConversation<'a> {
    root: &'a str,
    chat_path: Option<&'static str>,
    responses_path: &'static str,
    messages_path: &'static str,
    minimax: bool,
}

impl OfficialConversation<'_> {
    fn path(&self, protocol: Protocol) -> Option<&'static str> {
        match protocol {
            Protocol::OpenAiChat => self.chat_path,
            Protocol::OpenAiResponses => Some(self.responses_path),
            Protocol::Anthropic => Some(self.messages_path),
            _ => None,
        }
    }

    /// Whether the selected URL identifies a native endpoint for this wire.
    #[must_use]
    pub fn supports(&self, protocol: Protocol) -> bool {
        self.path(protocol).is_some()
    }

    pub(super) fn base_for(&self, protocol: Protocol) -> Option<String> {
        self.path(protocol)
            .map(|path| format!("{}{path}", self.root))
    }

    /// Native search paths whose output the gateway can relay and meter.
    #[must_use]
    pub fn supports_web_search(&self, protocol: Protocol) -> bool {
        protocol == Protocol::OpenAiResponses || (self.minimax && protocol == Protocol::Anthropic)
    }

    /// MiniMax Messages may return tool calls without search counts in usage.
    #[must_use]
    pub fn minimax_messages(&self, protocol: Protocol) -> bool {
        self.minimax && protocol == Protocol::Anthropic
    }
}

/// Matches only documented HTTPS hosts and base paths. For Zhipu the shared
/// Messages and Responses URLs do not identify the credential's Chat plan.
#[must_use]
pub fn official_conversation(base: &str) -> Option<OfficialConversation<'_>> {
    let (host, path) = base
        .trim_end_matches('/')
        .strip_prefix("https://")?
        .split_once('/')?;
    let root = &base[..8 + host.len()];
    match host {
        "open.bigmodel.cn" | "api.z.ai" => {
            let chat_path = match path {
                "api/paas/v4" => Some("/api/paas/v4"),
                "api/coding/paas/v4" => Some("/api/coding/paas/v4"),
                "api/v1" | "api/anthropic" | "api/anthropic/v1" => None,
                _ => return None,
            };
            Some(OfficialConversation {
                root,
                chat_path,
                responses_path: "/api/v1",
                messages_path: "/api/anthropic",
                minimax: false,
            })
        }
        "api.minimax.cn" | "api.minimax.io" | "api-us.minimax.io"
            if matches!(path, "v1" | "anthropic" | "anthropic/v1") =>
        {
            Some(OfficialConversation {
                root,
                chat_path: Some("/v1"),
                responses_path: "/v1",
                messages_path: "/anthropic",
                minimax: true,
            })
        }
        _ => None,
    }
}
