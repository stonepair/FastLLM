//! Helpers shared by the protocol converters.

use crate::ir::{Opaque, Unconvertible, Vendor};
use crate::relay::Protocol;

/// Rejects tool names neither OpenAI nor Anthropic accept. Renaming a tool
/// would make the model's calls stop matching the client's tools, so an
/// invalid name is an error, not a rewrite.
///
/// # Errors
/// When the name is empty, longer than 64 characters, or contains
/// characters other than ASCII letters, digits, `_` and `-`.
pub(crate) fn check_tool_name(
    name: &str,
    from: Protocol,
    to: Protocol,
) -> Result<(), Unconvertible> {
    let ok = !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
    if ok {
        Ok(())
    } else {
        Err(Unconvertible::new(
            from,
            to,
            format!("tool name `{name}` must be 1-64 characters of [a-zA-Z0-9_-]"),
        ))
    }
}

/// A tool-call id Anthropic accepts (`^[a-zA-Z0-9_-]+$`): invalid characters
/// become `_`, an empty id becomes `call`. Deterministic, so the same input
/// maps to the same id for both the call and its result.
pub(crate) fn anthropic_tool_id(id: &str) -> String {
    if !id.is_empty()
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return id.to_owned();
    }
    let cleaned: String = id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if cleaned.is_empty() {
        "call".to_owned()
    } else {
        cleaned
    }
}

/// A tool-call id OpenAI accepts (at most 64 characters). Longer ids keep a
/// prefix and get a hash of the full id, so distinct ids stay distinct.
pub(crate) fn openai_tool_id(id: &str) -> String {
    if id.len() <= 64 {
        return id.to_owned();
    }
    let hash = fnv1a(id.as_bytes());
    let prefix: String = id.chars().take(47).collect();
    format!("{prefix}_{hash:016x}")
}

fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// Prefix of a reasoning signature the gateway minted itself, to carry
/// reasoning through a client protocol that would otherwise lose it:
/// `fastllm-reasoning-v1:<vendor>:<data>` wraps another vendor's signature,
/// `fastllm-reasoning-v1:none` marks unsigned reasoning (e.g. DeepSeek's
/// `reasoning_content`). Vendor ciphertext never starts with this prefix.
const ENVELOPE: &str = "fastllm-reasoning-v1:";

/// Wraps a signature (or its absence) for a client that stores and replays
/// it verbatim (Anthropic `signature`, Responses `encrypted_content`).
pub(crate) fn wrap_reasoning(sig: Option<&Opaque>) -> String {
    match sig {
        Some(o) => format!("{ENVELOPE}{}:{}", o.vendor.as_str(), o.data),
        None => format!("{ENVELOPE}none"),
    }
}

/// Inverse of [`wrap_reasoning`]. `None` when `s` is not an envelope (a
/// vendor's own ciphertext) or is malformed; `Some(None)` for unsigned.
pub(crate) fn unwrap_reasoning(s: &str) -> Option<Option<Opaque>> {
    let rest = s.trim().strip_prefix(ENVELOPE)?;
    if rest == "none" {
        return Some(None);
    }
    let (vendor, data) = rest.split_once(':')?;
    let vendor = Vendor::from_name(vendor)?;
    (!data.is_empty()).then(|| {
        Some(Opaque {
            vendor,
            data: data.to_owned(),
        })
    })
}

/// Splits `data:<media type>;base64,<data>`.
pub(crate) fn parse_data_url(url: &str) -> Option<(String, String)> {
    let rest = url.strip_prefix("data:")?;
    let (meta, data) = rest.split_once(',')?;
    let media_type = meta.strip_suffix(";base64")?;
    Some((media_type.to_owned(), data.to_owned()))
}

/// `data:<media type>;base64,<data>`.
pub(crate) fn data_url(media_type: &str, data: &str) -> String {
    format!("data:{media_type};base64,{data}")
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn tool_names() {
        assert!(
            check_tool_name("get_weather-2", Protocol::Anthropic, Protocol::OpenAiChat).is_ok()
        );
        for bad in ["", "has space", "名字", &"x".repeat(65)] {
            assert!(
                check_tool_name(bad, Protocol::Anthropic, Protocol::OpenAiChat).is_err(),
                "{bad}"
            );
        }
    }

    #[test]
    fn tool_ids() {
        assert_eq!(anthropic_tool_id("call_abc-1"), "call_abc-1");
        assert_eq!(anthropic_tool_id("call:abc.1"), "call_abc_1");
        assert_eq!(anthropic_tool_id(""), "call");
        let long = "x".repeat(100);
        let a = openai_tool_id(&long);
        assert_eq!(a.len(), 64);
        assert_ne!(
            a,
            openai_tool_id(&format!("{long}y")),
            "distinct ids stay distinct"
        );
        assert_eq!(openai_tool_id("toolu_01A"), "toolu_01A");
    }

    #[test]
    fn reasoning_envelope() {
        let o = Opaque {
            vendor: Vendor::Anthropic,
            data: "EqQBCg+/=".into(),
        };
        assert_eq!(unwrap_reasoning(&wrap_reasoning(Some(&o))), Some(Some(o)));
        assert_eq!(unwrap_reasoning(&wrap_reasoning(None)), Some(None));
        assert_eq!(
            unwrap_reasoning("gAAAAB-openai-ciphertext"),
            None,
            "vendor ciphertext"
        );
        assert_eq!(
            unwrap_reasoning("fastllm-reasoning-v1:martian:xx"),
            None,
            "unknown vendor"
        );
        assert_eq!(
            unwrap_reasoning("fastllm-reasoning-v1:anthropic:"),
            None,
            "empty payload"
        );
    }

    #[test]
    fn data_urls() {
        assert_eq!(
            parse_data_url("data:image/png;base64,AAAA"),
            Some(("image/png".into(), "AAAA".into()))
        );
        assert_eq!(parse_data_url("https://x"), None);
        assert_eq!(parse_data_url("data:text/plain,hi"), None);
        assert_eq!(data_url("image/png", "AAAA"), "data:image/png;base64,AAAA");
    }
}
