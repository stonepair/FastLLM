//! Client identification from the `User-Agent` header (and the Claude Code
//! metadata hint), kept as a pure function so logs are classified at read
//! time: improving a rule also corrects the history, without a backfill.
//!
//! The result is the client's own claimed identity: a `User-Agent` can be
//! forged, so these labels describe traffic, not authenticated clients.

use serde::{Deserialize, Serialize};

/// Longest User-Agent stored with a request log, in bytes.
pub const MAX_USER_AGENT_BYTES: usize = 512;

/// Placeholder name for a request that carried no `User-Agent`.
pub const NO_USER_AGENT: &str = "(no user agent)";

/// Placeholder name for a `User-Agent` no rule recognizes.
pub const UNRECOGNIZED: &str = "(unrecognized)";

/// The write-time hint recorded when the request carried a Claude Code
/// `metadata.user_id`; used to classify a request whose `User-Agent` is
/// generic (an HTTP library or missing).
pub const CLAUDE_METADATA_HINT: &str = "claude_metadata";

/// What kind of program sent the request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClientKind {
    /// An interactive coding client: Claude Code, Codex, Cursor, ...
    Client,
    /// An SDK or agent framework: Anthropic SDK, OpenAI SDK, LiteLLM, ...
    Sdk,
    /// A generic HTTP library or command-line tool: curl, Go-http-client, ...
    Raw,
    /// A User-Agent no rule recognizes.
    Unknown,
    /// A request without a User-Agent.
    Empty,
}

impl ClientKind {
    /// Stable lowercase name, used in the admin API.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Client => "client",
            Self::Sdk => "sdk",
            Self::Raw => "raw",
            Self::Unknown => "unknown",
            Self::Empty => "empty",
        }
    }
}

/// One classified client: the product, its reported version and, when the
/// User-Agent names one (Claude Code's `cli` / `claude-vscode` / `sdk-ts`,
/// Codex's `tui` / `exec` / ...), the entrypoint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientInfo {
    pub kind: ClientKind,
    pub name: String,
    /// Empty when the User-Agent carries no usable version.
    pub version: String,
    /// Empty when the client has no entrypoint distinction.
    pub entrypoint: String,
}

impl ClientInfo {
    fn new(kind: ClientKind, name: &str, version: String, entrypoint: &str) -> Self {
        Self {
            kind,
            name: name.to_owned(),
            version,
            entrypoint: entrypoint.to_owned(),
        }
    }

    /// Whether the name is a placeholder rather than a product.
    #[must_use]
    pub fn is_placeholder(&self) -> bool {
        self.name == NO_USER_AGENT || self.name == UNRECOGNIZED
    }
}

/// Trims a raw `User-Agent` header to safe persisted text: valid UTF-8,
/// no control characters, at most [`MAX_USER_AGENT_BYTES`] bytes (cut on a
/// character boundary).
#[must_use]
pub fn normalize_user_agent(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let cleaned: String = text.chars().filter(|c| !c.is_control()).collect();
    let trimmed = cleaned.trim();
    let mut end = trimmed.len().min(MAX_USER_AGENT_BYTES);
    while end > 0 && !trimmed.is_char_boundary(end) {
        end -= 1;
    }
    trimmed[..end].trim().to_owned()
}

/// Classifies a request from its (normalized) `User-Agent` and the
/// write-time metadata hint. A generic `User-Agent` (HTTP library, unknown
/// or missing) with Claude Code's `metadata.user_id` counts as Claude Code;
/// an explicit client or SDK in the `User-Agent` always wins.
#[must_use]
pub fn classify(user_agent: Option<&str>, hint: Option<&str>) -> ClientInfo {
    let info = classify_user_agent(user_agent.unwrap_or(""));
    if hint == Some(CLAUDE_METADATA_HINT)
        && matches!(
            info.kind,
            ClientKind::Raw | ClientKind::Unknown | ClientKind::Empty
        )
    {
        return ClientInfo::new(ClientKind::Client, "Claude Code", String::new(), "metadata");
    }
    info
}

/// Classifies a `User-Agent` alone.
#[must_use]
pub fn classify_user_agent(user_agent: &str) -> ClientInfo {
    let ua = user_agent.trim();
    if ua.is_empty() {
        return ClientInfo::new(ClientKind::Empty, NO_USER_AGENT, String::new(), "");
    }
    claude(ua)
        .or_else(|| codex(ua))
        .or_else(|| cherry_studio(ua))
        .or_else(|| pi(ua))
        .or_else(|| sdk(ua))
        .or_else(|| raw_library(ua))
        .or_else(|| known_token_client(ua))
        .unwrap_or_else(|| unknown(ua))
}

/// Maps the label older rows stored (and the console showed) to the new
/// classification, so history stays readable.
#[must_use]
pub fn legacy_client_agent(label: &str) -> Option<ClientInfo> {
    let label = label.trim();
    if label.is_empty() {
        return None;
    }
    let (slug, version) = label.split_once('/').unwrap_or((label, ""));
    const SLUGS: &[(&str, &str)] = &[
        ("claude", "Claude Code"),
        ("codex", "Codex"),
        ("opencode", "OpenCode"),
        ("geminiCli", "Gemini CLI"),
        ("hermes", "Hermes Agent"),
        ("openclaw", "OpenClaw"),
        ("workbuddy", "WorkBuddy"),
        ("codebuddy", "CodeBuddy"),
        ("cursor", "Cursor"),
        ("cline", "Cline"),
        ("roocode", "Roo Code"),
        ("windsurf", "Windsurf"),
    ];
    let (_, name) = SLUGS.iter().find(|(s, _)| *s == slug)?;
    Some(ClientInfo::new(
        ClientKind::Client,
        name,
        clean_version(version),
        "",
    ))
}

/// Whether `metadata.user_id` has either Claude Code format: the legacy
/// `user_<64 hex>_account_<uuid or empty>_session_<uuid>` string, or the
/// JSON object with non-empty `device_id` and `session_id`.
#[must_use]
pub fn is_claude_code_metadata_user_id(raw: &str) -> bool {
    let raw = raw.trim();
    if raw.is_empty() {
        return false;
    }
    if raw.starts_with('{') {
        #[derive(Deserialize)]
        struct UserId {
            #[serde(default)]
            device_id: Option<String>,
            #[serde(default)]
            session_id: Option<String>,
        }
        return serde_json::from_str::<UserId>(raw).is_ok_and(|u| {
            u.device_id.is_some_and(|d| !d.is_empty())
                && u.session_id.is_some_and(|s| !s.is_empty())
        });
    }
    let Some(rest) = raw.strip_prefix("user_") else {
        return false;
    };
    let Some((device, rest)) = rest.split_once("_account_") else {
        return false;
    };
    if device.len() != 64 || !device.bytes().all(|b| b.is_ascii_hexdigit()) {
        return false;
    }
    let Some((account, session)) = rest.split_once("_session_") else {
        return false;
    };
    if !account.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-') {
        return false;
    }
    session.len() == 36 && session.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
}

fn eq_ignore(value: &str, expected: &str) -> bool {
    value.eq_ignore_ascii_case(expected)
}

fn starts_ignore(value: &str, prefix: &str) -> bool {
    let v = value.as_bytes();
    let p = prefix.as_bytes();
    v.len() >= p.len() && v[..p.len()].eq_ignore_ascii_case(p)
}

/// Byte offset of `needle` in `haystack`, ASCII case-insensitively.
fn find_ignore(haystack: &str, needle: &str) -> Option<usize> {
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    if n.is_empty() || h.len() < n.len() {
        return None;
    }
    h.windows(n.len())
        .position(|window| window.eq_ignore_ascii_case(n))
}

/// First whitespace-separated word and the remainder after it.
fn first_token(value: &str) -> (&str, &str) {
    match value.find(|c: char| c.is_ascii_whitespace()) {
        Some(end) => (&value[..end], value[end..].trim_start()),
        None => (value, ""),
    }
}

/// Splits a `product/version` token; a token without `/` has no version.
fn product_version(token: &str) -> (&str, &str) {
    token.split_once('/').unwrap_or((token, ""))
}

/// Sanitizes a reported version: bounded length, safe characters, and it
/// must look like a version (start with a digit or `v`).
fn clean_version(raw: &str) -> String {
    let version: String = raw
        .chars()
        .take(48)
        .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+' | '_'))
        .collect();
    if version.is_empty()
        || !version
            .bytes()
            .next()
            .is_some_and(|c| c.is_ascii_digit() || c == b'v')
    {
        return String::new();
    }
    version
}

fn sanitize_entrypoint(raw: &str) -> String {
    raw.to_ascii_lowercase()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        .take(32)
        .collect()
}

/// Claude Code and the Claude Agent SDK share the `claude-cli/` product
/// name; the parenthesized entrypoint tells them apart:
///
/// ```text
/// claude-cli/2.1.263 (external, cli)
/// claude-cli/2.1.241 (external, claude-vscode, agent-sdk/0.3.241)
/// claude-cli/2.1.263 (external, sdk-ts, agent-sdk/0.3.220)
/// ```
fn claude(ua: &str) -> Option<ClientInfo> {
    let (token, rest) = first_token(ua);
    let (product, version) = product_version(token);
    if !(eq_ignore(product, "claude-cli") || eq_ignore(product, "claude-code")) {
        return None;
    }
    let entrypoint = claude_entrypoint(rest);
    let sdk = entrypoint.starts_with("sdk-");
    Some(ClientInfo::new(
        if sdk {
            ClientKind::Sdk
        } else {
            ClientKind::Client
        },
        if sdk {
            "Claude Agent SDK"
        } else {
            "Claude Code"
        },
        clean_version(version),
        &entrypoint,
    ))
}

/// The entrypoint named inside Claude Code's User-Agent parentheses: the
/// second comma-separated field when there are several (`external, cli`),
/// else the only field unless it is just `external`.
fn claude_entrypoint(rest: &str) -> String {
    let Some(open) = rest.find('(') else {
        return String::new();
    };
    let Some(len) = rest[open + 1..].find(')') else {
        return String::new();
    };
    let inside = &rest[open + 1..open + 1 + len];
    let mut parts = inside.split(',').map(str::trim);
    let first = parts.next().unwrap_or("");
    let entry = match parts.next() {
        Some(second) => second,
        None if !eq_ignore(first, "external") => first,
        None => "",
    };
    sanitize_entrypoint(entry)
}

/// Codex client family: `codex_cli_rs`, `codex-tui`, `codex_vscode`,
/// `codex_exec`, ... The entrypoint is the variant after `codex-`/`codex_`.
fn codex(ua: &str) -> Option<ClientInfo> {
    let (token, _) = first_token(ua);
    let (product, version) = product_version(token);
    let p = product.to_ascii_lowercase();
    let entry = if p == "codex-tui" || p == "codex_tui" {
        "tui"
    } else if p == "codex-exec" || p == "codex_exec" {
        "exec"
    } else if p == "codex_cli_rs" || p == "codex-cli" || p == "codex_cli" {
        "cli"
    } else if p.starts_with("codex_vscode_copilot") || p.starts_with("codex-vscode-copilot") {
        "vscode-copilot"
    } else if p.starts_with("codex_vscode") || p.starts_with("codex-vscode") {
        "vscode"
    } else if p.starts_with("codex_chatgpt_desktop")
        || p.starts_with("codex-chatgpt-desktop")
        || p.starts_with("codex_desktop")
        || p.starts_with("codex-desktop")
    {
        "desktop"
    } else if p.starts_with("codex_app") || p.starts_with("codex-app") {
        "app"
    } else if p == "codex_sdk_ts" || p == "codex-sdk-ts" {
        "sdk-ts"
    } else if p.starts_with("codex-") || p.starts_with("codex_") || p == "codex" {
        ""
    } else if starts_ignore(ua, "codex ") {
        // The `Codex ` family prefix (Codex Desktop and similar) is kept
        // with its space so a bare `codex` cannot match unrelated products.
        ""
    } else {
        return None;
    };
    Some(ClientInfo::new(
        ClientKind::Client,
        "Codex",
        clean_version(version),
        entry,
    ))
}

/// Cherry Studio is an Electron app: its product token sits inside a
/// browser User-Agent (`... CherryStudio/1.9.12 Chrome/...`).
fn cherry_studio(ua: &str) -> Option<ClientInfo> {
    let start = find_ignore(ua, "cherrystudio/")? + "cherrystudio/".len();
    let rest = &ua[start..];
    let version = rest
        .split(|c: char| c.is_ascii_whitespace() || matches!(c, ')' | ';' | ','))
        .next()
        .unwrap_or("");
    Some(ClientInfo::new(
        ClientKind::Client,
        "Cherry Studio",
        clean_version(version),
        "",
    ))
}

/// The `pi` client sends `pi (linux ...; x64)` without a version; keep a
/// right boundary so `pip/` and `pino` do not match.
fn pi(ua: &str) -> Option<ClientInfo> {
    let (token, _) = first_token(ua);
    let (product, version) = product_version(token);
    if !eq_ignore(product, "pi") {
        return None;
    }
    let version = if token == product {
        String::new()
    } else {
        let version = clean_version(version);
        if version.is_empty() {
            return None;
        }
        version
    };
    Some(ClientInfo::new(ClientKind::Client, "pi", version, ""))
}

fn sdk(ua: &str) -> Option<ClientInfo> {
    let (token, rest) = first_token(ua);
    let (product, language) = product_version(token);
    let p = product.to_ascii_lowercase();
    let entry = sanitize_entrypoint(language);
    if entry.is_empty() {
        return None;
    }
    // `Anthropic/Python 0.87.0`, `AsyncAnthropic/JS 0.123.0`,
    // `OpenAI/Python 1.0`: the language is in the slash, the SDK version
    // is the next whitespace-separated token.
    if matches!(
        p.as_str(),
        "anthropic" | "asyncanthropic" | "openai" | "asyncopenai"
    ) {
        let name = if p.ends_with("anthropic") {
            "Anthropic SDK"
        } else {
            "OpenAI SDK"
        };
        let version = rest.split_ascii_whitespace().next().unwrap_or("");
        return Some(ClientInfo::new(
            ClientKind::Sdk,
            name,
            clean_version(version),
            &entry,
        ));
    }
    if p == "litellm" {
        return Some(ClientInfo::new(
            ClientKind::Sdk,
            "LiteLLM",
            clean_version(language),
            "",
        ));
    }
    if p == "ai"
        && rest
            .split_ascii_whitespace()
            .any(|t| starts_ignore(t, "ai-sdk/"))
    {
        return Some(ClientInfo::new(
            ClientKind::Sdk,
            "Vercel AI SDK",
            clean_version(language),
            "",
        ));
    }
    if p == "ai-sdk" {
        // `ai-sdk/anthropic/3.0.103`: the provider is the slash part, the
        // version is the segment after it.
        let mut parts = token.split('/');
        let _ = parts.next()?;
        let _provider = parts.next()?;
        let version = parts.next().unwrap_or("");
        return Some(ClientInfo::new(
            ClientKind::Sdk,
            "Vercel AI SDK",
            clean_version(version),
            "",
        ));
    }
    if p.starts_with("langchain") {
        return Some(ClientInfo::new(
            ClientKind::Sdk,
            "LangChain",
            clean_version(language),
            "",
        ));
    }
    None
}

fn raw_library(ua: &str) -> Option<ClientInfo> {
    let (token, rest) = first_token(ua);
    let (product, version) = product_version(token);
    let p = product.to_ascii_lowercase();
    if p == "python"
        && let Some(next) = rest.split_ascii_whitespace().next()
    {
        let (name, version) = product_version(next);
        if eq_ignore(name, "aiohttp") {
            return Some(ClientInfo::new(
                ClientKind::Raw,
                "aiohttp",
                clean_version(version),
                "",
            ));
        }
    }
    if p == "node" && (token == product || !clean_version(version).is_empty()) {
        return Some(ClientInfo::new(
            ClientKind::Raw,
            "node",
            clean_version(version),
            "",
        ));
    }
    const RAW: &[(&str, &str)] = &[
        ("curl", "curl"),
        ("wget", "wget"),
        ("go-http-client", "Go-http-client"),
        ("python-httpx", "python-httpx"),
        ("python-requests", "python-requests"),
        ("python-urllib", "Python-urllib"),
        ("axios", "axios"),
        ("node-fetch", "node-fetch"),
        ("undici", "undici"),
        ("bun", "Bun"),
        ("deno", "Deno"),
        ("okhttp", "okhttp"),
        ("java-http-client", "Java-http-client"),
        ("reqwest", "reqwest"),
        ("postmanruntime", "Postman"),
        ("insomnia", "Insomnia"),
        ("apifox", "Apifox"),
    ];
    let (_, name) = RAW.iter().find(|(product, _)| eq_ignore(product, &p))?;
    Some(ClientInfo::new(
        ClientKind::Raw,
        name,
        clean_version(version),
        "",
    ))
}

/// Interactive clients matched as a whole whitespace-separated token, so
/// a product embedded in a browser-like User-Agent still counts.
const CLIENT_PRODUCTS: &[(&str, &str)] = &[
    ("opencode", "OpenCode"),
    ("roocode", "Roo Code"),
    ("roo-code", "Roo Code"),
    ("roo_code", "Roo Code"),
    ("kilocode", "Kilo Code"),
    ("kilo-code", "Kilo Code"),
    ("kilo_code", "Kilo Code"),
    ("cline", "Cline"),
    ("crush", "Crush"),
    ("goose", "Goose"),
    ("aider", "Aider"),
    ("zed", "Zed"),
    ("gemini-cli", "Gemini CLI"),
    ("gemini_cli", "Gemini CLI"),
    ("hermes", "Hermes Agent"),
    ("hermes-agent", "Hermes Agent"),
    ("hermesagent", "Hermes Agent"),
    ("workbuddy", "WorkBuddy"),
    ("openclaw", "OpenClaw"),
    ("codebuddy", "CodeBuddy"),
    ("cursor", "Cursor"),
    ("windsurf", "Windsurf"),
];

fn known_token_client(ua: &str) -> Option<ClientInfo> {
    for raw in ua.split_ascii_whitespace() {
        let token = raw.trim_matches(|c: char| matches!(c, '(' | ')' | ';' | ',' | '"'));
        let (product, version) = product_version(token);
        if let Some((_, name)) = CLIENT_PRODUCTS
            .iter()
            .find(|(product_name, _)| eq_ignore(product, product_name))
        {
            return Some(ClientInfo::new(
                ClientKind::Client,
                name,
                clean_version(version),
                "",
            ));
        }
    }
    None
}

fn unknown(ua: &str) -> ClientInfo {
    let (token, _) = first_token(ua);
    let (product, version) = product_version(token);
    let name: String = product
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        .take(64)
        .collect();
    if name.is_empty() || eq_ignore(&name, "mozilla") {
        return ClientInfo::new(ClientKind::Unknown, UNRECOGNIZED, String::new(), "");
    }
    ClientInfo::new(ClientKind::Unknown, &name, clean_version(version), "")
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn client(kind: ClientKind, name: &str, version: &str, entrypoint: &str) -> ClientInfo {
        ClientInfo::new(kind, name, version.to_owned(), entrypoint)
    }

    #[test]
    fn classifies_interactive_clients_and_entrypoints() {
        for (ua, want) in [
            (
                "claude-cli/2.1.263 (external, cli)",
                client(ClientKind::Client, "Claude Code", "2.1.263", "cli"),
            ),
            (
                "claude-cli/2.1.241 (external, claude-vscode, agent-sdk/0.3.241)",
                client(
                    ClientKind::Client,
                    "Claude Code",
                    "2.1.241",
                    "claude-vscode",
                ),
            ),
            (
                "claude-cli/2.1.263 (external, sdk-ts, agent-sdk/0.3.220)",
                client(ClientKind::Sdk, "Claude Agent SDK", "2.1.263", "sdk-ts"),
            ),
            (
                "claude-cli/2.1.263 (external, sdk-cli)",
                client(ClientKind::Sdk, "Claude Agent SDK", "2.1.263", "sdk-cli"),
            ),
            (
                "claude-cli/2.1.80",
                client(ClientKind::Client, "Claude Code", "2.1.80", ""),
            ),
            (
                "claude-code/1.0.0",
                client(ClientKind::Client, "Claude Code", "1.0.0", ""),
            ),
            (
                "codex_cli_rs/0.98.0",
                client(ClientKind::Client, "Codex", "0.98.0", "cli"),
            ),
            (
                "codex-tui/0.147.0 (Ubuntu 22.4.0; x86_64) vscode/1.132.0 (codex-tui; 0.147.0)",
                client(ClientKind::Client, "Codex", "0.147.0", "tui"),
            ),
            (
                "codex_exec/0.139.0 (Ubuntu 22.4.0; x86_64)",
                client(ClientKind::Client, "Codex", "0.139.0", "exec"),
            ),
            (
                "codex_vscode/1.2.3",
                client(ClientKind::Client, "Codex", "1.2.3", "vscode"),
            ),
            (
                "opencode/1.18.18 ai-sdk/provider-utils/4.0.27 runtime/bun/1.3.14",
                client(ClientKind::Client, "OpenCode", "1.18.18", ""),
            ),
            (
                "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) CherryStudio/1.9.12 Chrome/146.0.0.0 Electron/41.2.1 Safari/537.36",
                client(ClientKind::Client, "Cherry Studio", "1.9.12", ""),
            ),
            (
                "pi (linux 7.0.12-linuxkit; arm64)",
                client(ClientKind::Client, "pi", "", ""),
            ),
            (
                "WorkBuddy/5.7.7 WorkBuddy/5.7.7 CLI/2.156.0",
                client(ClientKind::Client, "WorkBuddy", "5.7.7", ""),
            ),
            (
                "HermesAgent/0.5.2",
                client(ClientKind::Client, "Hermes Agent", "0.5.2", ""),
            ),
            (
                "openclaw/2026.8.2",
                client(ClientKind::Client, "OpenClaw", "2026.8.2", ""),
            ),
            (
                "gemini-cli/0.11.0",
                client(ClientKind::Client, "Gemini CLI", "0.11.0", ""),
            ),
            (
                "roo-code/3.1.0",
                client(ClientKind::Client, "Roo Code", "3.1.0", ""),
            ),
            (
                "kilo-code/4.2.1",
                client(ClientKind::Client, "Kilo Code", "4.2.1", ""),
            ),
            (
                "Mozilla/5.0 (X11; Linux x86_64) Cursor/1.7.0 Chrome/120",
                client(ClientKind::Client, "Cursor", "1.7.0", ""),
            ),
            (
                "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) Windsurf/2.0.0",
                client(ClientKind::Client, "Windsurf", "2.0.0", ""),
            ),
        ] {
            assert_eq!(classify_user_agent(ua), want, "{ua}");
        }
    }

    #[test]
    fn classifies_sdks_frameworks_and_http_libraries() {
        for (ua, want) in [
            (
                "Anthropic/Python 0.87.0",
                client(ClientKind::Sdk, "Anthropic SDK", "0.87.0", "python"),
            ),
            (
                "AsyncAnthropic/Python 0.120.0",
                client(ClientKind::Sdk, "Anthropic SDK", "0.120.0", "python"),
            ),
            (
                "Anthropic/JS 0.123.0",
                client(ClientKind::Sdk, "Anthropic SDK", "0.123.0", "js"),
            ),
            (
                "OpenAI/Python 1.0",
                client(ClientKind::Sdk, "OpenAI SDK", "1.0", "python"),
            ),
            (
                "AsyncOpenAI/JS 6.1.0",
                client(ClientKind::Sdk, "OpenAI SDK", "6.1.0", "js"),
            ),
            (
                "litellm/1.89.0",
                client(ClientKind::Sdk, "LiteLLM", "1.89.0", ""),
            ),
            (
                "ai/6.0.185 ai-sdk/provider-utils/4.0.50 runtime/node.js/24",
                client(ClientKind::Sdk, "Vercel AI SDK", "6.0.185", ""),
            ),
            (
                "ai-sdk/anthropic/3.0.103 ai-sdk/provider-utils/4.0.50",
                client(ClientKind::Sdk, "Vercel AI SDK", "3.0.103", ""),
            ),
            (
                "langchain-core/0.3.0",
                client(ClientKind::Sdk, "LangChain", "0.3.0", ""),
            ),
            ("curl/8.5.0", client(ClientKind::Raw, "curl", "8.5.0", "")),
            (
                "Go-http-client/2.0",
                client(ClientKind::Raw, "Go-http-client", "2.0", ""),
            ),
            (
                "python-httpx/0.28.1",
                client(ClientKind::Raw, "python-httpx", "0.28.1", ""),
            ),
            (
                "Python/3.14 aiohttp/3.10.0",
                client(ClientKind::Raw, "aiohttp", "3.10.0", ""),
            ),
            (
                "Python-urllib/3.14",
                client(ClientKind::Raw, "Python-urllib", "3.14", ""),
            ),
            ("node", client(ClientKind::Raw, "node", "", "")),
            (
                "undici/6.21.0",
                client(ClientKind::Raw, "undici", "6.21.0", ""),
            ),
            (
                "undici-proxy/1.0",
                client(ClientKind::Unknown, "undici-proxy", "1.0", ""),
            ),
            (
                "reqwest/0.12.5",
                client(ClientKind::Raw, "reqwest", "0.12.5", ""),
            ),
            (
                "okhttp/4.12.0",
                client(ClientKind::Raw, "okhttp", "4.12.0", ""),
            ),
            (
                "PostmanRuntime/7.43.0",
                client(ClientKind::Raw, "Postman", "7.43.0", ""),
            ),
        ] {
            assert_eq!(classify_user_agent(ua), want, "{ua}");
        }
    }

    #[test]
    fn prefixes_do_not_swallow_lookalikes() {
        for ua in ["pip/24.0", "pino/9.0", "piston"] {
            assert_ne!(classify_user_agent(ua).name, "pi", "{ua}");
        }
    }

    #[test]
    fn unclassified_user_agents_keep_their_product_name() {
        assert_eq!(
            classify_user_agent("stonepair-probe/1.0"),
            client(ClientKind::Unknown, "stonepair-probe", "1.0", "")
        );
        assert_eq!(
            classify_user_agent(
                "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36"
            ),
            client(ClientKind::Unknown, UNRECOGNIZED, "", "")
        );
        assert_eq!(
            classify_user_agent(""),
            client(ClientKind::Empty, NO_USER_AGENT, "", "")
        );
        assert_eq!(
            classify_user_agent("   "),
            client(ClientKind::Empty, NO_USER_AGENT, "", "")
        );
    }

    #[test]
    fn metadata_hint_classifies_generic_user_agents_only() {
        assert_eq!(
            classify(Some("Go-http-client/2.0"), Some(CLAUDE_METADATA_HINT)),
            client(ClientKind::Client, "Claude Code", "", "metadata")
        );
        assert_eq!(
            classify(None, Some(CLAUDE_METADATA_HINT)),
            client(ClientKind::Client, "Claude Code", "", "metadata")
        );
        // An explicit SDK or client in the User-Agent wins over metadata.
        assert_eq!(
            classify(Some("opencode/1.2.3"), Some(CLAUDE_METADATA_HINT)),
            client(ClientKind::Client, "OpenCode", "1.2.3", "")
        );
        assert_eq!(
            classify(Some("Anthropic/Python 0.87.0"), Some(CLAUDE_METADATA_HINT)),
            client(ClientKind::Sdk, "Anthropic SDK", "0.87.0", "python")
        );
    }

    #[test]
    fn recognizes_claude_code_metadata_user_id_formats() {
        let legacy = "user_a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2_account__session_123e4567-e89b-12d3-a456-426614174000";
        assert!(is_claude_code_metadata_user_id(legacy));
        let with_account = "user_a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2_account_550e8400-e29b-41d4-a716-446655440000_session_123e4567-e89b-12d3-a456-426614174000";
        assert!(is_claude_code_metadata_user_id(with_account));
        let json = r#"{"device_id":"d61f76d0","account_uuid":"","session_id":"c72554f2-1234-5678-abcd-123456789abc"}"#;
        assert!(is_claude_code_metadata_user_id(json));
        for bad in [
            "",
            "someone@example.com",
            "session_123e4567-e89b-12d3-a456-426614174000",
            "user_a1b2c3d4_account__session_123e4567-e89b-12d3-a456-426614174000",
            r#"{"account_uuid":"","session_id":"c72554f2-1234-5678-abcd-123456789abc"}"#,
            r#"{"device_id":"d61f76d0"}"#,
        ] {
            assert!(!is_claude_code_metadata_user_id(bad), "{bad}");
        }
    }

    #[test]
    fn legacy_labels_map_to_the_new_classification() {
        assert_eq!(
            legacy_client_agent("claude/2.1.15"),
            Some(client(ClientKind::Client, "Claude Code", "2.1.15", ""))
        );
        assert_eq!(
            legacy_client_agent("geminiCli"),
            Some(client(ClientKind::Client, "Gemini CLI", "", ""))
        );
        assert_eq!(legacy_client_agent("claudeApproval"), None);
    }

    #[test]
    fn normalizes_persisted_user_agents() {
        assert_eq!(
            normalize_user_agent(b"  claude-cli/2.1.15 \r\n"),
            "claude-cli/2.1.15"
        );
        let long = "a".repeat(MAX_USER_AGENT_BYTES + 10);
        assert_eq!(
            normalize_user_agent(long.as_bytes()).len(),
            MAX_USER_AGENT_BYTES
        );
        // Multi-byte characters are not split at the byte cap.
        let wide = "é".repeat(MAX_USER_AGENT_BYTES);
        let normalized = normalize_user_agent(wide.as_bytes());
        assert!(normalized.len() <= MAX_USER_AGENT_BYTES);
        assert!(normalized.chars().all(|c| c == 'é'));
    }
}
