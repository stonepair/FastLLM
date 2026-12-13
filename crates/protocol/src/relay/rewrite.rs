//! Editing top-level request fields while copying every other field's
//! bytes verbatim.

use std::borrow::Cow;

use serde::Deserialize;
use serde_json::value::RawValue;

/// Replaces or inserts top-level fields of a JSON object and returns the new
/// body. All other fields are copied as raw bytes in their original order;
/// nested values are never parsed.
///
/// Each replacement value must already be serialized JSON.
///
/// # Errors
/// Returns an error when `body` is not a JSON object.
pub fn rewrite_top_level(
    body: &[u8],
    replace: &[(&str, &RawValue)],
) -> Result<Vec<u8>, serde_json::Error> {
    edit_top_level(body, replace, &[])
}

/// [`rewrite_top_level`], also dropping the top-level fields in `remove`.
///
/// # Errors
/// Returns an error when `body` is not a JSON object.
pub fn edit_top_level(
    body: &[u8],
    replace: &[(&str, &RawValue)],
    remove: &[&str],
) -> Result<Vec<u8>, serde_json::Error> {
    // `RawValue` keeps each value's bytes; a Vec keeps the original key order
    // (and duplicate keys, which serde_json would otherwise reject or merge).
    let fields: OrderedFields<'_> = serde_json::from_slice(body)?;
    let mut out = Vec::with_capacity(body.len() + 64);
    out.push(b'{');
    let mut first = true;
    let mut push =
        |out: &mut Vec<u8>, key: &str, value: &RawValue| -> Result<(), serde_json::Error> {
            if !std::mem::take(&mut first) {
                out.push(b',');
            }
            serde_json::to_writer(&mut *out, key)?;
            out.push(b':');
            out.extend_from_slice(value.get().as_bytes());
            Ok(())
        };
    let mut done = vec![false; replace.len()];
    for (key, value) in &fields.0 {
        match replace.iter().position(|(k, _)| *k == key.as_ref()) {
            Some(i) => {
                if !done[i] {
                    push(&mut out, key, replace[i].1)?;
                    done[i] = true;
                }
            }
            None if remove.contains(&key.as_ref()) => {}
            None => push(&mut out, key, value)?,
        }
    }
    for (i, (key, value)) in replace.iter().enumerate() {
        if !done[i] {
            push(&mut out, key, value)?;
        }
    }
    out.push(b'}');
    Ok(out)
}

/// Top-level fields of a JSON object, in order, values unparsed.
struct OrderedFields<'a>(Vec<(Cow<'a, str>, &'a RawValue)>);

impl<'de: 'a, 'a> Deserialize<'de> for OrderedFields<'a> {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V<'a>(std::marker::PhantomData<&'a ()>);
        impl<'de: 'a, 'a> serde::de::Visitor<'de> for V<'a> {
            type Value = OrderedFields<'a>;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a JSON object")
            }
            fn visit_map<M: serde::de::MapAccess<'de>>(
                self,
                mut map: M,
            ) -> Result<Self::Value, M::Error> {
                let mut fields = Vec::with_capacity(map.size_hint().unwrap_or(16));
                while let Some(entry) = map.next_entry::<Cow<'de, str>, &'de RawValue>()? {
                    fields.push(entry);
                }
                Ok(OrderedFields(fields))
            }
        }
        d.deserialize_map(V(std::marker::PhantomData))
    }
}

/// `stream_options` with `include_usage: true` merged in, preserving any
/// other options the client set. Without it, OpenAI-compatible upstreams
/// send no usage on streamed responses and the request cannot be billed.
///
/// # Errors
/// Returns an error when `existing` is not a JSON object.
pub fn stream_options_with_usage(
    existing: Option<&RawValue>,
) -> Result<Box<RawValue>, serde_json::Error> {
    let include = serde_json::value::to_raw_value(&true)?;
    match existing {
        Some(raw) if raw.get().trim() != "null" => {
            let merged = rewrite_top_level(raw.get().as_bytes(), &[("include_usage", &include)])?;
            // `rewrite_top_level` emits valid JSON from valid JSON.
            RawValue::from_string(String::from_utf8_lossy(&merged).into_owned())
        }
        _ => RawValue::from_string(r#"{"include_usage":true}"#.to_owned()),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn raw(s: &str) -> Box<RawValue> {
        RawValue::from_string(s.to_owned()).unwrap()
    }

    #[test]
    fn rewrite_keeps_other_bytes_and_order() {
        let body = br#"{"model":"alias","temperature":1,"messages":[{"role":"user","content":"x"}],"z":{"a" : 1}}"#;
        let out = rewrite_top_level(body, &[("model", &raw(r#""gpt-4o-2024""#))]).unwrap();
        assert_eq!(
            std::str::from_utf8(&out).unwrap(),
            r#"{"model":"gpt-4o-2024","temperature":1,"messages":[{"role":"user","content":"x"}],"z":{"a" : 1}}"#,
            "integer form and inner whitespace untouched"
        );
    }

    #[test]
    fn rewrite_appends_missing_keys() {
        let out = rewrite_top_level(
            br#"{"model":"m"}"#,
            &[("stream_options", &raw(r#"{"include_usage":true}"#))],
        )
        .unwrap();
        assert_eq!(
            std::str::from_utf8(&out).unwrap(),
            r#"{"model":"m","stream_options":{"include_usage":true}}"#
        );
    }

    #[test]
    fn edit_drops_fields() {
        let out = edit_top_level(
            br#"{"model":"m","a":1,"b":2}"#,
            &[("v", &raw(r#""x""#))],
            &["model", "b"],
        )
        .unwrap();
        assert_eq!(std::str::from_utf8(&out).unwrap(), r#"{"a":1,"v":"x"}"#);
    }

    #[test]
    fn rewrite_rejects_non_object() {
        assert!(rewrite_top_level(b"[1,2]", &[]).is_err());
    }

    #[test]
    fn stream_options_merge() {
        assert_eq!(
            stream_options_with_usage(None).unwrap().get(),
            r#"{"include_usage":true}"#
        );
        let existing = raw(r#"{"include_obfuscation":false,"include_usage":false}"#);
        assert_eq!(
            stream_options_with_usage(Some(&existing)).unwrap().get(),
            r#"{"include_obfuscation":false,"include_usage":true}"#
        );
    }
}
