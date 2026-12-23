//! Identify only explicit product/version tokens. SDK user agents are not
//! enough to infer which application uses the SDK.
use axum::http::{HeaderMap, header};

pub(super) fn identify(headers: &HeaderMap) -> Option<String> {
    let ua = headers.get(header::USER_AGENT)?.to_str().ok()?;
    let known = [
        ("claude-cli", "claude"),
        ("claude-code", "claude"),
        ("codex_cli_rs", "codex"),
        ("codex-cli", "codex"),
        ("opencode", "opencode"),
        ("gemini-cli", "geminiCli"),
        ("hermesagent", "hermes"),
        ("hermes-agent", "hermes"),
        ("openclaw", "openclaw"),
        ("workbuddy", "workbuddy"),
        ("codebuddy", "codebuddy"),
        ("cursor", "cursor"),
        ("cline", "cline"),
        ("roo-code", "roocode"),
        ("windsurf", "windsurf"),
    ];
    for token in ua.split_ascii_whitespace() {
        let token = token.trim_matches(|c: char| matches!(c, '(' | ')' | ';' | ','));
        let (product, version) = token.split_once('/').unwrap_or((token, ""));
        if let Some((_, name)) = known.iter().find(|(p, _)| product.eq_ignore_ascii_case(p)) {
            let version: String = version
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
                return Some((*name).to_owned());
            }
            return Some(format!("{name}/{version}"));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn detects_explicit_products_without_guessing_from_sdk() {
        for (ua, expected) in [
            ("claude-cli/2.1.15 (external, cli)", Some("claude/2.1.15")),
            ("codex_cli_rs/0.98.0", Some("codex/0.98.0")),
            ("HermesAgent/0.5.2", Some("hermes/0.5.2")),
            (
                "WorkBuddy/5.9.4 workbuddy-ai/5.9.4",
                Some("workbuddy/5.9.4"),
            ),
            ("openclaw/2026.8.2", Some("openclaw/2026.8.2")),
            ("opencode/1.2.3", Some("opencode/1.2.3")),
            ("OpenAI/Python 1.0", None),
        ] {
            let mut h = HeaderMap::new();
            h.insert(header::USER_AGENT, ua.parse().unwrap());
            assert_eq!(identify(&h).as_deref(), expected, "{ua}");
        }
    }
}
