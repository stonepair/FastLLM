//! Reading single SSE events of a passthrough stream: how much content
//! they carry and whether the answer has started.

use serde::Deserialize;
use serde_json::value::RawValue;

use super::Protocol;

/// Bytes of generated content in one SSE `data:` payload of `protocol`:
/// text, reasoning, refusals and tool-call arguments, without the JSON
/// around them. For estimating output when a stream ends without usage:
/// an OpenAI chunk is some 150 bytes of envelope for a token or two, so
/// counting raw bytes bills dozens of times what was generated. new-api
/// and LiteLLM count the text received too.
///
/// Only the fields that carry content are parsed; other events cost one
/// failed parse into a struct of borrowed strings.
#[must_use]
pub fn stream_event_content_bytes(protocol: Protocol, data: &[u8]) -> u64 {
    fn len(s: Option<&RawValue>) -> u64 {
        // The raw JSON string, quotes and escapes included: close enough,
        // and never smaller than the text.
        s.map_or(0, |v| v.get().len().saturating_sub(2) as u64)
    }
    match protocol {
        Protocol::OpenAiEmbeddings | Protocol::Rerank => 0,
        Protocol::OpenAiChat => {
            #[derive(Deserialize)]
            struct C<'a> {
                #[serde(borrow, default)]
                choices: Vec<Choice<'a>>,
            }
            #[derive(Deserialize)]
            struct Choice<'a> {
                #[serde(borrow)]
                delta: Option<Delta<'a>>,
            }
            #[derive(Deserialize)]
            struct Delta<'a> {
                #[serde(borrow)]
                content: Option<&'a RawValue>,
                #[serde(borrow)]
                reasoning_content: Option<&'a RawValue>,
                #[serde(borrow)]
                reasoning: Option<&'a RawValue>,
                #[serde(borrow)]
                refusal: Option<&'a RawValue>,
                #[serde(borrow, default)]
                tool_calls: Vec<Call<'a>>,
            }
            #[derive(Deserialize)]
            struct Call<'a> {
                #[serde(borrow)]
                function: Option<Func<'a>>,
            }
            #[derive(Deserialize)]
            struct Func<'a> {
                #[serde(borrow)]
                name: Option<&'a RawValue>,
                #[serde(borrow)]
                arguments: Option<&'a RawValue>,
            }
            let Ok(c) = serde_json::from_slice::<C<'_>>(data) else {
                return 0;
            };
            c.choices
                .iter()
                .filter_map(|c| c.delta.as_ref())
                .map(|d| {
                    len(d.content)
                        + len(d.reasoning_content)
                        + len(d.reasoning)
                        + len(d.refusal)
                        + d.tool_calls
                            .iter()
                            .filter_map(|t| t.function.as_ref())
                            .map(|f| len(f.name) + len(f.arguments))
                            .sum::<u64>()
                })
                .sum()
        }
        Protocol::OpenAiResponses => {
            // `response.output_text.delta`, `.reasoning_summary_text.delta`,
            // `.function_call_arguments.delta` and the like all carry
            // `delta`.
            #[derive(Deserialize)]
            struct E<'a> {
                #[serde(rename = "type", borrow)]
                kind: &'a str,
                #[serde(borrow)]
                delta: Option<&'a RawValue>,
            }
            match serde_json::from_slice::<E<'_>>(data) {
                Ok(e) if e.kind.ends_with(".delta") => len(e.delta),
                _ => 0,
            }
        }
        Protocol::Anthropic => {
            #[derive(Deserialize)]
            struct E<'a> {
                #[serde(borrow)]
                delta: Option<D<'a>>,
            }
            #[derive(Deserialize)]
            struct D<'a> {
                #[serde(borrow)]
                text: Option<&'a RawValue>,
                #[serde(borrow)]
                thinking: Option<&'a RawValue>,
                #[serde(borrow)]
                partial_json: Option<&'a RawValue>,
            }
            serde_json::from_slice::<E<'_>>(data)
                .ok()
                .and_then(|e| e.delta)
                .map_or(0, |d| len(d.text) + len(d.thinking) + len(d.partial_json))
        }
        Protocol::Gemini => {
            #[derive(Deserialize)]
            struct C<'a> {
                #[serde(borrow, default)]
                candidates: Vec<Cand<'a>>,
            }
            #[derive(Deserialize)]
            struct Cand<'a> {
                #[serde(borrow)]
                content: Option<Content<'a>>,
            }
            #[derive(Deserialize)]
            struct Content<'a> {
                #[serde(borrow, default)]
                parts: Vec<Part<'a>>,
            }
            #[derive(Deserialize)]
            #[serde(rename_all = "camelCase")]
            struct Part<'a> {
                #[serde(borrow)]
                text: Option<&'a RawValue>,
                #[serde(borrow)]
                function_call: Option<&'a RawValue>,
            }
            let Ok(c) = serde_json::from_slice::<C<'_>>(data) else {
                return 0;
            };
            c.candidates
                .iter()
                .filter_map(|c| c.content.as_ref())
                .flat_map(|c| &c.parts)
                .map(|p| len(p.text) + p.function_call.map_or(0, |f| f.get().len() as u64))
                .sum()
        }
    }
}

/// What one SSE `data:` payload says about whether a stream has really
/// started, for deciding while nothing has reached the client yet whether
/// a failure can still be retried elsewhere.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamStart {
    /// Preamble only (a role, an empty delta, metadata, a ping): keep
    /// waiting.
    Wait,
    /// Content, a tool call, reasoning, or the end of the answer: from
    /// here the stream belongs to the client.
    Started,
    /// The upstream sent an error event in place of an answer.
    Failed,
}

/// Classifies one SSE `data:` payload of `protocol` (see [`StreamStart`]).
/// Only the first few events of a stream are looked at, so they are
/// parsed in full.
#[must_use]
pub fn stream_event_start(protocol: Protocol, data: &[u8]) -> StreamStart {
    let data = data.trim_ascii();
    if data == b"[DONE]" {
        return StreamStart::Started;
    }
    let Ok(v) = serde_json::from_slice::<serde_json::Value>(data) else {
        // Not JSON: not ours to judge; let the client see it.
        return StreamStart::Started;
    };
    let non_empty = |v: Option<&serde_json::Value>| match v {
        Some(serde_json::Value::String(s)) => !s.is_empty(),
        Some(serde_json::Value::Array(a)) => !a.is_empty(),
        Some(serde_json::Value::Null) | None => false,
        Some(_) => true,
    };
    if v.get("error").is_some_and(|e| !e.is_null()) {
        return StreamStart::Failed;
    }
    match protocol {
        Protocol::OpenAiEmbeddings | Protocol::Rerank => StreamStart::Wait,
        Protocol::OpenAiChat => {
            let started = v["choices"].as_array().is_some_and(|cs| {
                cs.iter().any(|c| {
                    let d = &c["delta"];
                    non_empty(d.get("content"))
                        || non_empty(d.get("tool_calls"))
                        || non_empty(d.get("reasoning_content"))
                        || non_empty(d.get("reasoning"))
                        || non_empty(d.get("refusal"))
                        || non_empty(c.get("finish_reason"))
                })
            });
            if started {
                StreamStart::Started
            } else {
                StreamStart::Wait
            }
        }
        Protocol::OpenAiResponses => match v["type"].as_str().unwrap_or("") {
            "error" | "response.failed" => StreamStart::Failed,
            "response.created"
            | "response.in_progress"
            | "response.queued"
            | "response.output_item.added"
            | "response.content_part.added" => StreamStart::Wait,
            _ => StreamStart::Started,
        },
        Protocol::Anthropic => match v["type"].as_str().unwrap_or("") {
            "error" => StreamStart::Failed,
            "message_start" | "content_block_start" | "ping" => StreamStart::Wait,
            _ => StreamStart::Started,
        },
        Protocol::Gemini => {
            let started = v["candidates"].as_array().is_some_and(|cs| {
                cs.iter().any(|c| {
                    non_empty(c.get("finishReason"))
                        || c["content"]["parts"].as_array().is_some_and(|ps| {
                            ps.iter().any(|p| {
                                non_empty(p.get("text"))
                                    || non_empty(p.get("functionCall"))
                                    || non_empty(p.get("inlineData"))
                            })
                        })
                })
            });
            if started {
                StreamStart::Started
            } else {
                StreamStart::Wait
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::relay::*;

    #[test]
    fn content_bytes_count_generated_text_not_envelopes() {
        let n = |p, d: &str| stream_event_content_bytes(p, d.as_bytes());
        let chunk = r#"{"id":"chatcmpl-1","object":"chat.completion.chunk","created":1,"model":"m","choices":[{"index":0,"delta":{"content":"Hello"},"finish_reason":null}]}"#;
        assert_eq!(n(Protocol::OpenAiChat, chunk), 5);
        let tool = r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"{\"a\":1}"}}]}}]}"#;
        assert_eq!(
            n(Protocol::OpenAiChat, tool),
            9,
            "raw JSON string, escapes included"
        );
        assert_eq!(
            n(
                Protocol::OpenAiChat,
                r#"{"choices":[{"delta":{"reasoning_content":"why"}}]}"#
            ),
            3
        );
        assert_eq!(
            n(
                Protocol::OpenAiChat,
                r#"{"choices":[],"usage":{"prompt_tokens":3}}"#
            ),
            0
        );
        assert_eq!(n(Protocol::OpenAiChat, "[DONE]"), 0);

        assert_eq!(
            n(
                Protocol::OpenAiResponses,
                r#"{"type":"response.output_text.delta","item_id":"m","delta":"abc"}"#
            ),
            3
        );
        assert_eq!(
            n(
                Protocol::OpenAiResponses,
                r#"{"type":"response.created","response":{}}"#
            ),
            0
        );

        let text = r#"{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Hi there"}}"#;
        assert_eq!(n(Protocol::Anthropic, text), 8);
        let think = r#"{"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"hmm"}}"#;
        assert_eq!(n(Protocol::Anthropic, think), 3);
        let start = r#"{"type":"message_start","message":{"usage":{"input_tokens":10}}}"#;
        assert_eq!(n(Protocol::Anthropic, start), 0);
        let end = r#"{"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":4}}"#;
        assert_eq!(n(Protocol::Anthropic, end), 0);

        let gem = r#"{"candidates":[{"content":{"role":"model","parts":[{"text":"Yes"}]}}]}"#;
        assert_eq!(n(Protocol::Gemini, gem), 3);
    }

    #[test]
    fn streams_start_at_content_not_preamble() {
        use StreamStart::*;
        let chat = |s: &str| stream_event_start(Protocol::OpenAiChat, s.as_bytes());
        assert_eq!(
            chat(r#"{"choices":[{"delta":{"role":"assistant","content":""}}]}"#),
            Wait
        );
        assert_eq!(chat(r#"{"choices":[{"delta":{"content":"Hi"}}]}"#), Started);
        assert_eq!(
            chat(r#"{"choices":[{"delta":{"tool_calls":[{"index":0}]}}]}"#),
            Started
        );
        assert_eq!(
            chat(r#"{"choices":[{"delta":{},"finish_reason":"stop"}]}"#),
            Started
        );
        assert_eq!(chat(r#"{"error":{"message":"overloaded"}}"#), Failed);
        assert_eq!(chat("[DONE]"), Started);

        let anthropic = |s: &str| stream_event_start(Protocol::Anthropic, s.as_bytes());
        assert_eq!(anthropic(r#"{"type":"message_start","message":{}}"#), Wait);
        assert_eq!(anthropic(r#"{"type":"ping"}"#), Wait);
        assert_eq!(
            anthropic(r#"{"type":"content_block_delta","delta":{"type":"thinking_delta"}}"#),
            Started
        );
        assert_eq!(
            anthropic(r#"{"type":"error","error":{"type":"overloaded_error"}}"#),
            Failed
        );

        let responses = |s: &str| stream_event_start(Protocol::OpenAiResponses, s.as_bytes());
        assert_eq!(responses(r#"{"type":"response.created"}"#), Wait);
        assert_eq!(
            responses(r#"{"type":"response.output_text.delta"}"#),
            Started
        );
        assert_eq!(responses(r#"{"type":"response.failed"}"#), Failed);

        let gemini = |s: &str| stream_event_start(Protocol::Gemini, s.as_bytes());
        assert_eq!(
            gemini(r#"{"candidates":[{"content":{"parts":[{"text":""}]}}]}"#),
            Wait
        );
        assert_eq!(
            gemini(r#"{"candidates":[{"content":{"parts":[{"text":"Hi"}]}}]}"#),
            Started
        );
    }
}
