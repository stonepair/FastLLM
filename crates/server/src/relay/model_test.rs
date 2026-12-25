//! Testing one model of an upstream with a real request.
//!
//! An upstream can only be known to work by asking it to generate: a key
//! may list a model it cannot call, an account may be out of credit, a
//! compatible upstream may answer 200 with an error inside. So a test
//! sends the smallest real request in the upstream's own protocol ("hi",
//! at most [`MAX_TOKENS`] tokens out), through the same code as client
//! requests ([`super::prepare`], [`super::send`], [`super::respond`]): it
//! is written to the request log (marked with its [`Origin`]), counted in
//! the metrics, and its outcome feeds the key's health like a client
//! request's would.
//!
//! As in new-api, a 2xx answer is not enough: the body must parse, carry
//! no error, and a stream must carry an event with content.
//!
//! A test is billed like any request, to the account of the admin who
//! ran it, at the model's base price (no group, so no ratio); it is not
//! refused for a spent quota, since an admin needs to check an upstream
//! whatever their own account owes. A probe has no one behind it and is
//! not billed; the request log tells it apart by its origin.

use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use axum::http::HeaderMap;
use bytes::Bytes;
use fastllm_core::health::Penalty;
use fastllm_core::schedule::{BodySays, Verdict, body_says, of_status, with_body};
use fastllm_protocol::relay::{
    Protocol, StreamStart, Usage, response_usage, stream_event_start, stream_event_usage,
};
use fastllm_store::Origin;
use serde_json::{Value, json};

use super::{Incoming, RequestId, RequestLog, prepare, respond, send};
use crate::error::Chain;
use crate::state::{AppState, Attempt, Upstream};

/// Most output a test asks for: enough for a word or two. 16 is also the
/// least OpenAI's reasoning models and the Responses API accept.
pub(crate) const MAX_TOKENS: u32 = 16;

/// Most of a response read to judge it.
const BODY_LIMIT: usize = 1 << 20;

/// Most characters of the model's reply or an error kept in the result.
const SNIPPET: usize = 200;

/// What a test found.
#[derive(Debug)]
pub(crate) struct Tested {
    /// The model as clients name it.
    pub(crate) model: String,
    pub(crate) stream: bool,
    /// The model answered.
    pub(crate) ok: bool,
    /// Upstream HTTP status; `None` when no response came.
    pub(crate) status: Option<u16>,
    pub(crate) latency_ms: u32,
    /// Until the response headers.
    pub(crate) first_byte_ms: Option<u32>,
    /// Why it failed: the upstream's message, or the transport error.
    pub(crate) error: Option<String>,
    /// The start of what the model said. Empty when it spent its few
    /// tokens thinking, which still counts as working.
    pub(crate) reply: String,
    pub(crate) usage: Usage,
    /// The id the request is logged under.
    pub(crate) request_id: String,
}

/// Sends a test request for `model` (the client's name) to `upstream`,
/// logs it as `origin`, bills it as `billing` says (`None` for a probe
/// only), and records the outcome in the key's health.
/// The caller decides whether the key may be used (a probe claims it
/// first); a test ignores the upstream's concurrency limit but counts as
/// one request in flight.
pub(crate) async fn run(
    st: &AppState,
    upstream: Arc<Upstream>,
    model: &str,
    stream: bool,
    origin: Origin,
    billing: Option<(crate::billing::Payer, Arc<AppState>)>,
) -> Tested {
    let protocol = upstream.protocol;
    let stream = stream && !protocol.is_non_conversation();
    let id = RequestId::new();
    let headers = HeaderMap::new();
    let request_body = body(protocol, model, upstream.upstream_model(model), stream);
    let quote = async {
        let Some((payer, _)) = &billing else {
            return Ok((None, None));
        };
        let Some(settler) = &st.shared_settler else {
            let _catalog = st.ready_local_catalog().await?;
            return Ok((Some(Arc::new(st.ledger.request_pricing(model))), None));
        };
        let hold = crate::billing::SharedReservation::start_model_test(
            settler,
            &st.ledger,
            *payer,
            crate::billing::Ask {
                model,
                speed_tier: Default::default(),
                tools: Default::default(),
                body_bytes: if protocol == Protocol::Rerank {
                    0
                } else {
                    request_body.len()
                },
                max_output: protocol.is_non_conversation().then_some(0),
                groups: &[],
            },
        )
        .await?;
        let pricing = hold.pricing.clone();
        Ok::<_, crate::error::RelayError>((
            Some(pricing),
            Some(crate::billing::Reservation::Shared(Box::new(hold))),
        ))
    }
    .await;
    let (pricing, reservation) = match quote {
        Ok(quote) => quote,
        Err(error) => {
            return Tested {
                model: model.to_owned(),
                stream,
                ok: false,
                status: Some(error.status().as_u16()),
                latency_ms: 0,
                first_byte_ms: None,
                error: Some(Chain(&error).to_string()),
                reply: String::new(),
                usage: Usage::default(),
                request_id: id.as_str().to_owned(),
            };
        }
    };
    let billing_lease = reservation
        .as_ref()
        .and_then(crate::billing::Reservation::lease);
    let req = Incoming {
        protocol,
        headers: &headers,
        body: request_body,
        model: model.to_owned(),
        stream,
        speed_tier: fastllm_protocol::relay::SpeedTier::default(),
        model_in_path: protocol == Protocol::Gemini,
        hops: 1,
        api_key_id: None,
        received_at_ms: fastllm_core::clock::unix_millis(),
        sink: st.request_log_writer(),
        logged: Arc::new(AtomicBool::new(false)),
        billing,
        pricing,
        reservation: std::sync::Mutex::new(reservation),
        session: None,
        idempotency_key_hash: None,
        oauth_tokens: st.oauth_tokens(),
        api_key_groups: None,
        admission: std::sync::Mutex::new(None),
        id: id.clone(),
        metrics: st.metrics.clone(),
        origin,
        claude_safeguards: false,
        claude_review_deadline: None,
        approval_id: None,
        user_agent: super::client_user_agent(&headers),
        client_hint: None,
    };
    let attempt = Attempt {
        upstream,
        wire: protocol,
    };
    // Counted as a request in flight, but never refused for the
    // upstream's limit: an admin asked for it, and a probe is one request.
    let stored_id = attempt.upstream.stored_id();
    let slot = match stored_id {
        Some(id) => st.acquire_upstream(id, None).await,
        None => Ok(None),
    };
    let mut out = Tested {
        model: model.to_owned(),
        stream,
        ok: false,
        status: None,
        latency_ms: 0,
        first_byte_ms: None,
        error: None,
        reply: String::new(),
        usage: Usage::default(),
        request_id: id.as_str().to_owned(),
    };
    // No deadline of its own: the upstream's first-byte timeout bounds the
    // wait for headers and the read timeout a silent body, and cutting
    // the exchange short would leave it out of the request log.
    let started = Instant::now();
    let judged = match slot {
        Ok(slot) => tokio::select! {
            biased;
            () = crate::shared_routing::lost(slot.as_ref().and_then(crate::shared_routing::Slot::lease)) => {
                out.error = Some("upstream concurrency lease lost".to_owned());
                Judged::Refused
            }
            () = crate::shared_routing::lost(billing_lease) => {
                out.error = Some("billing hold lost".to_owned());
                Judged::Refused
            }
            result = exchange(&req, &attempt, &mut out) => result,
        },
        Err(error) => {
            out.error = Some(Chain(&error).to_string());
            Judged::Refused
        }
    };
    out.latency_ms = millis(started.elapsed());
    out.ok = judged == Judged::Answered;
    if stored_id.is_some() {
        record(st, &attempt, model, judged).await;
    }
    tracing::info!(
        upstream = %attempt.upstream.name,
        model,
        origin = origin.as_str(),
        ok = out.ok,
        status = out.status,
        latency_ms = out.latency_ms,
        error = out.error.as_deref(),
        "model test"
    );
    out
}

/// What a test says about the key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Judged {
    /// The model answered.
    Answered,
    /// The key is refused or the upstream failed: cool the key down.
    Failed(Penalty),
    /// The key does not serve this model; it may serve others.
    LacksModel,
    /// The request itself was refused (a bad request): nothing is known
    /// about the key.
    Refused,
}

/// Sends the test and reads the answer into `out`.
async fn exchange(req: &Incoming<'_>, attempt: &Attempt, out: &mut Tested) -> Judged {
    let started = Instant::now();
    let prepared = match prepare(req, attempt) {
        Ok(p) => p,
        Err(e) => {
            out.error = Some(Chain(&e).to_string());
            return Judged::Refused;
        }
    };
    let answer = match send(req, attempt, &prepared, 1, started).await {
        Ok(r) => r,
        Err(super::SendError::Dispatch(error)) => {
            out.error = Some(Chain(&error).to_string());
            return Judged::Refused;
        }
        Err(super::SendError::Upstream(e)) => {
            let penalty = crate::relay::upstream_auth::verdict_of(&e).penalty;
            let err = crate::error::RelayError::from(e);
            out.error = Some(Chain(&err).to_string());
            RequestLog::new(req, attempt, 1, started)
                .failed(req, err.status().as_u16())
                .await;
            return Judged::Failed(penalty.unwrap_or(Penalty::Transient));
        }
    };
    out.first_byte_ms = Some(millis(started.elapsed()));
    let status = answer.status().as_u16();
    out.status = Some(status);
    let headers = answer.headers().clone();
    let sse = super::is_sse(&headers);
    let log = RequestLog::new(req, attempt, 1, started);
    // Relayed as a client's answer would be, so the row and the usage
    // are the same; the body is then read here instead of by a client.
    let response = match respond(req, attempt, prepared, answer, log, None).await {
        Ok(r) => r,
        Err(e) => {
            out.error = Some(Chain(&e).to_string());
            return Judged::Failed(Penalty::Transient);
        }
    };
    let body = match axum::body::to_bytes(response.into_body(), BODY_LIMIT).await {
        Ok(b) => b,
        Err(e) => {
            out.error = Some(format!("the answer broke off: {e}"));
            return Judged::Failed(Penalty::Transient);
        }
    };
    let text = String::from_utf8_lossy(&body);
    if !(200..300).contains(&status) {
        out.error = Some(reason(&text).unwrap_or_else(|| format!("HTTP {status}")));
        let says = body_says(status, &text);
        if says == BodySays::LacksModel {
            return Judged::LacksModel;
        }
        let verdict: Verdict =
            with_body(of_status(status, |n| headers.get(n)?.to_str().ok()), says);
        return verdict.penalty.map_or(Judged::Refused, Judged::Failed);
    }
    let read = if sse {
        read_stream(req.protocol, &body)
    } else {
        read_whole(req.protocol, &body)
    };
    match read {
        Ok((reply, usage)) => {
            out.reply = reply.chars().take(SNIPPET).collect();
            out.usage = usage;
            Judged::Answered
        }
        // A 2xx with an error inside, or no answer at all: the upstream
        // is not serving, whatever its status says.
        Err(e) => {
            out.error = Some(e);
            Judged::Failed(Penalty::Transient)
        }
    }
}

/// Feeds the outcome to the key's health, as the retry loop does for a
/// client request: a key that answered is healthy and serves the model;
/// one the upstream refused or failed cools down.
async fn record(st: &AppState, attempt: &Attempt, model: &str, judged: Judged) {
    use crate::shared_routing::RoutingOutcome;
    let outcome = match judged {
        Judged::Answered => RoutingOutcome::Success,
        Judged::Failed(p) => RoutingOutcome::Failure(p),
        Judged::LacksModel => RoutingOutcome::Lacks,
        Judged::Refused => return,
    };
    st.record_upstream(attempt, model, outcome).await;
}

/// The test request for `protocol`, naming `model` (the client's name;
/// the relay maps it). `upstream` is the name the upstream knows, which
/// decides how OpenAI's reasoning models are asked.
fn body(protocol: Protocol, model: &str, sent_as: &str, stream: bool) -> Bytes {
    let hi = "hi";
    let v = match protocol {
        Protocol::OpenAiChat => {
            let mut v = json!({
                "model": model,
                "messages": [{"role": "user", "content": hi}],
                "stream": stream,
            });
            // OpenAI's reasoning models refuse `max_tokens`.
            let limit = if is_openai_reasoning(sent_as) {
                "max_completion_tokens"
            } else {
                "max_tokens"
            };
            v[limit] = MAX_TOKENS.into();
            v
        }
        Protocol::OpenAiResponses => json!({
            "model": model,
            "input": hi,
            "max_output_tokens": MAX_TOKENS,
            "stream": stream,
            "store": false,
        }),
        Protocol::Anthropic => json!({
            "model": model,
            "messages": [{"role": "user", "content": hi}],
            "max_tokens": MAX_TOKENS,
            "stream": stream,
        }),
        Protocol::OpenAiEmbeddings => json!({"model": model, "input": hi}),
        Protocol::Rerank => json!({"model": model, "query": hi, "documents": [hi], "top_n": 1}),
        Protocol::Gemini => json!({
            "contents": [{"role": "user", "parts": [{"text": hi}]}],
            "generationConfig": {"maxOutputTokens": MAX_TOKENS},
        }),
    };
    Bytes::from(v.to_string())
}

/// OpenAI's o-series and GPT-5 models, which take
/// `max_completion_tokens` only.
fn is_openai_reasoning(model: &str) -> bool {
    let m = model
        .rsplit('/')
        .next()
        .unwrap_or(model)
        .to_ascii_lowercase();
    ["o1", "o3", "o4", "gpt-5"]
        .iter()
        .any(|p| m == *p || m.starts_with(&format!("{p}-")))
}

/// A complete answer's text and usage, or why it is not an answer.
fn read_whole(protocol: Protocol, body: &[u8]) -> Result<(String, Usage), String> {
    let v: Value =
        serde_json::from_slice(body).map_err(|e| format!("the answer is not JSON: {e}"))?;
    if let Some(e) = error_of(&v) {
        return Err(e);
    }
    let text = match protocol {
        Protocol::OpenAiChat => v
            .pointer("/choices/0/message/content")
            .and_then(Value::as_str)
            .map(str::to_owned),
        Protocol::OpenAiResponses => Some(
            v["output"]
                .as_array()
                .into_iter()
                .flatten()
                .flat_map(|item| item["content"].as_array().into_iter().flatten())
                .filter_map(|c| c["text"].as_str())
                .collect(),
        ),
        Protocol::Anthropic => Some(
            v["content"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|c| c["text"].as_str())
                .collect(),
        ),
        Protocol::Gemini => Some(gemini_text(&v)),
        Protocol::OpenAiEmbeddings | Protocol::Rerank => None,
    };
    let answered = match protocol {
        Protocol::OpenAiChat => v["choices"].as_array().is_some_and(|c| !c.is_empty()),
        Protocol::OpenAiResponses => v["output"].is_array() || v["status"].is_string(),
        Protocol::Anthropic => v["content"].is_array(),
        Protocol::Gemini => v["candidates"].as_array().is_some_and(|c| !c.is_empty()),
        Protocol::OpenAiEmbeddings => v
            .pointer("/data/0/embedding")
            .is_some_and(|e| e.is_array() || e.is_string()),
        Protocol::Rerank => v
            .pointer("/results/0/relevance_score")
            .is_some_and(Value::is_number),
    };
    if !answered {
        return Err("the answer has no output".into());
    }
    Ok((
        text.unwrap_or_default(),
        response_usage(protocol, body).unwrap_or_default(),
    ))
}

/// A stream's text and usage, or why it is not an answer: an error event,
/// or no event with content.
fn read_stream(protocol: Protocol, body: &[u8]) -> Result<(String, Usage), String> {
    let mut text = String::new();
    let mut usage = Usage::default();
    let mut started = false;
    for line in body.split(|b| *b == b'\n') {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        let Some(data) = line.strip_prefix(b"data:") else {
            continue;
        };
        let data = data.trim_ascii();
        if data.is_empty() {
            continue;
        }
        match stream_event_start(protocol, data) {
            StreamStart::Failed => {
                let msg = serde_json::from_slice::<Value>(data)
                    .ok()
                    .and_then(|v| error_of(&v))
                    .unwrap_or_else(|| "the stream carried an error".into());
                return Err(msg);
            }
            StreamStart::Started => started = true,
            StreamStart::Wait => {}
        }
        if let Some(u) = stream_event_usage(protocol, data) {
            usage.merge(u);
        }
        if let Ok(v) = serde_json::from_slice::<Value>(data) {
            text.push_str(&delta_text(protocol, &v));
        }
    }
    if !started {
        return Err("the stream ended without an answer".into());
    }
    Ok((text, usage))
}

/// The text one stream event adds.
fn delta_text(protocol: Protocol, v: &Value) -> String {
    match protocol {
        Protocol::OpenAiChat => v
            .pointer("/choices/0/delta/content")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        Protocol::OpenAiResponses if v["type"] == "response.output_text.delta" => {
            v["delta"].as_str().unwrap_or_default().to_owned()
        }
        Protocol::Anthropic if v["type"] == "content_block_delta" => v
            .pointer("/delta/text")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        Protocol::Gemini => gemini_text(v),
        _ => String::new(),
    }
}

fn gemini_text(v: &Value) -> String {
    v.pointer("/candidates/0/content/parts")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|p| p["thought"] != true)
        .filter_map(|p| p["text"].as_str())
        .collect()
}

/// The message of an error object in an answer, if it carries one.
fn error_of(v: &Value) -> Option<String> {
    let e = v.get("error").filter(|e| !e.is_null())?;
    let msg = e
        .get("message")
        .and_then(Value::as_str)
        .or_else(|| e.as_str())
        .map_or_else(|| e.to_string(), str::to_owned);
    Some(msg.chars().take(SNIPPET).collect())
}

/// A short reason from an error body: its `error.message` or `message`
/// when it is JSON, else the start of the text.
fn reason(body: &str) -> Option<String> {
    let parsed: Option<Value> = serde_json::from_str(body).ok();
    let msg = parsed.as_ref().and_then(|v| {
        v.pointer("/error/message")
            .or_else(|| v.get("message"))
            .or_else(|| v.get("error"))
            .and_then(Value::as_str)
    });
    let text = msg.unwrap_or(body).trim();
    (!text.is_empty()).then(|| text.chars().take(SNIPPET).collect())
}

fn millis(d: Duration) -> u32 {
    u32::try_from(d.as_millis()).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn reasoning_models_get_max_completion_tokens() {
        let b: Value = serde_json::from_slice(&body(Protocol::OpenAiChat, "x", "o3-mini", false))
            .unwrap_or_default();
        assert_eq!(b["max_completion_tokens"], MAX_TOKENS);
        assert!(b.get("max_tokens").is_none());
        let b: Value =
            serde_json::from_slice(&body(Protocol::OpenAiChat, "x", "gpt-4o-mini", false))
                .unwrap_or_default();
        assert_eq!(b["max_tokens"], MAX_TOKENS);
        assert!(is_openai_reasoning("openai/gpt-5"));
        assert!(!is_openai_reasoning("o1x"));
        assert!(!is_openai_reasoning("gpt-4o"));
    }

    #[test]
    fn a_whole_answer_needs_output_and_no_error() {
        let ok = br#"{"choices":[{"message":{"content":"Hello"}}],"usage":{"prompt_tokens":8,"completion_tokens":1}}"#;
        let (text, usage) = read_whole(Protocol::OpenAiChat, ok).unwrap_or_default();
        assert_eq!((text.as_str(), usage.input, usage.output), ("Hello", 8, 1));
        let inside = br#"{"error":{"message":"upstream quota exhausted"}}"#;
        assert_eq!(
            read_whole(Protocol::OpenAiChat, inside).unwrap_err(),
            "upstream quota exhausted"
        );
        assert!(read_whole(Protocol::OpenAiChat, b"<html>").is_err());
        assert!(read_whole(Protocol::OpenAiChat, b"{}").is_err());
        let claude = br#"{"content":[{"type":"text","text":"Hi"}],"usage":{"input_tokens":3,"output_tokens":1}}"#;
        assert_eq!(
            read_whole(Protocol::Anthropic, claude)
                .unwrap_or_default()
                .0,
            "Hi"
        );
    }

    #[test]
    fn a_stream_needs_content_and_no_error_event() {
        let ok = b"data: {\"choices\":[{\"delta\":{\"role\":\"assistant\"}}]}\n\n\
                   data: {\"choices\":[{\"delta\":{\"content\":\"He\"}}]}\n\n\
                   data: {\"choices\":[{\"delta\":{\"content\":\"llo\"}}]}\n\n\
                   data: [DONE]\n\n";
        assert_eq!(
            read_stream(Protocol::OpenAiChat, ok).unwrap_or_default().0,
            "Hello"
        );
        let failed =
            b"event: error\ndata: {\"type\":\"error\",\"error\":{\"message\":\"Overloaded\"}}\n\n";
        assert_eq!(
            read_stream(Protocol::Anthropic, failed).unwrap_err(),
            "Overloaded"
        );
        let empty = b"data: {\"choices\":[{\"delta\":{\"role\":\"assistant\"}}]}\n\n";
        assert!(read_stream(Protocol::OpenAiChat, empty).is_err());
    }
}
