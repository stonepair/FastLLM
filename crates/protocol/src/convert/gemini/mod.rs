//! Gemini `generateContent` ↔ IR.
//!
//! Gemini-specific rules handled here, each checked against the official
//! documentation or discovery document:
//!
//! - **Thought signatures.** Gemini validates the `thoughtSignature` of the
//!   first `functionCall` part of every step in the current turn and
//!   returns 400 when it is missing. History from another vendor has no
//!   Gemini signature, so that part gets Google's documented placeholder
//!   (`skip_thought_signature_validator`, base64-encoded because the field
//!   is `format: byte`). Real signatures are replayed on the part they came
//!   with; parallel calls after the first stay unsigned, as Gemini sends
//!   them.
//! - **Tool schemas** go in `parametersJsonSchema`, which takes standard
//!   JSON Schema; the legacy `parameters` field accepts only an OpenAPI
//!   subset and would need lossy cleaning.
//! - **Function call ids** are optional: older models omit them. Missing ids
//!   are synthesised as `call_<n>` on decode; Gemini responses are matched
//!   to calls by `name`, so results always carry the call's name.
//! - **Empty parts** are rejected by the API, so empty turns are dropped.
//! - **Streams** have no block structure: each chunk is a full response
//!   with the next fragments, and the decoder opens a new IR block whenever
//!   the part kind changes.

mod request;
mod response;
mod stream;

pub use request::{decode_request, encode_request};
pub use response::{decode_response, encode_response};
pub use stream::{StreamDecoder, StreamEncoder};

use std::collections::HashMap;

use serde_json::{Map, Value};

use crate::convert::util::{check_tool_name, parse_data_url, unwrap_reasoning, wrap_reasoning};
use crate::gemini as g;
use crate::ir::{
    Arguments, Diagnostics, Effort, Event, FunctionTool, Media, Message, Opaque, OutputFormat,
    Part, Reasoning, Request, Response, Role, Sampling, StopReason, ToolCall, ToolChoice,
    ToolResult, Unconvertible, Vendor,
};
use crate::relay::{Protocol, ServiceTier, SpeedTier, Usage};

const ME: Protocol = Protocol::Gemini;

/// Google's documented value for a function call whose real signature is
/// unavailable, base64-encoded for the `bytes` field.
const BYPASS_SIGNATURE: &str = "c2tpcF90aG91Z2h0X3NpZ25hdHVyZV92YWxpZGF0b3I=";

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::request::openapi_to_json_schema;
    use super::*;

    /// Standard base64 with padding, enough to check the constant.
    fn b64(input: &[u8]) -> String {
        const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::new();
        for c in input.chunks(3) {
            let n = c
                .iter()
                .enumerate()
                .fold(0u32, |n, (i, b)| n | u32::from(*b) << (16 - 8 * i));
            for i in 0..4 {
                out.push(if i <= c.len() {
                    A[(n >> (18 - 6 * i) & 63) as usize] as char
                } else {
                    '='
                });
            }
        }
        out
    }

    #[test]
    fn bypass_signature_is_googles_documented_value() {
        assert_eq!(BYPASS_SIGNATURE, b64(b"skip_thought_signature_validator"));
    }

    #[test]
    fn openapi_schema_to_json_schema() {
        let s = serde_json::json!({"type": "OBJECT", "properties": {"a": {"type": "STRING", "nullable": true}}, "propertyOrdering": ["a"]});
        assert_eq!(
            openapi_to_json_schema(&s),
            serde_json::json!({"type": "object", "properties": {"a": {"type": ["string", "null"]}}})
        );
    }
}
