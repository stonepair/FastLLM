//! Cross-format relay: the client and the routed upstream speak different
//! protocols, so the request and the response go through the IR.
//!
//! Anthropic, OpenAI Chat, OpenAI Responses and Gemini convert in every
//! direction. Upstream errors are forwarded unchanged; the
//! client's SDK still gets a well-formed error body, just in the upstream's
//! envelope.

use std::pin::Pin;
use std::task::{Context, Poll};

use axum::body::Body;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::Response;
use bytes::Bytes;
use fastllm_protocol::anthropic as a;
use fastllm_protocol::convert::{
    anthropic as ca, gemini as cg, openai_chat as co, openai_responses as cr,
};
use fastllm_protocol::gemini as g;
use fastllm_protocol::ir::{self, Diagnostics, Event};
use fastllm_protocol::openai_chat as o;
use fastllm_protocol::openai_responses as r;
use fastllm_protocol::relay::{Protocol, Usage};
use fastllm_providers::Provider;
use futures::{Stream, StreamExt, TryStreamExt};

use crate::error::{RelayError, UpstreamError, UpstreamFailure};
use crate::relay::moonshot_search;
use crate::relay::sse::{StreamEnd, StreamSettlement, wait_for_finalization};
use crate::relay::{Incoming, RequestLog, forward_response_headers, is_sse};
use crate::state::Upstream;
use fastllm_core::clock::unix_secs;

/// A request encoded for an upstream of another protocol, ready to send
/// (and to resend to another key of the same upstream).
pub(crate) struct Encoded {
    pub(crate) body: Bytes,
    pub(crate) upstream_model: String,
    /// Whether the upstream is asked to stream; the IR decides.
    pub(crate) stream: bool,
    d: Diagnostics,
    moonshot_search: bool,
}

/// Converts the client's request for `upstream`, which speaks `upstream`.
pub(crate) fn encode(
    req: &Incoming<'_>,
    upstream: &Upstream,
    wire: Protocol,
) -> Result<Encoded, RelayError> {
    let client = req.protocol;
    let mut d = Diagnostics::default();
    let (mut ir, search) = if client == Protocol::Anthropic
        && wire == Protocol::OpenAiResponses
        && upstream.moonshot_search(&req.model)
    {
        let mut messages =
            serde_json::from_slice::<a::MessagesRequest>(&req.body).map_err(bad_request)?;
        let search = moonshot_search::take_tool(&mut messages)?;
        moonshot_search::replay_history(&mut messages);
        (
            ca::decode_request(&messages, wire, &mut d).map_err(bad_request)?,
            search,
        )
    } else {
        (
            decode_request(client, wire, &req.body, &req.model, req.stream, &mut d)?,
            None,
        )
    };
    upstream.provider.prepare_request(&mut ir, wire, &mut d);
    let upstream_model = upstream.upstream_model(&req.model).to_owned();
    let moonshot_search = search.is_some();
    let body = if let Some(search) = search {
        let mut request =
            cr::encode_request(&ir, &upstream_model, client, &mut d).map_err(bad_request)?;
        moonshot_search::configure(&mut request, search);
        serde_json::to_vec(&request)
            .map(Bytes::from)
            .map_err(RelayError::internal)?
    } else {
        encode_request(
            &ir,
            wire,
            &upstream_model,
            client,
            upstream.provider,
            &mut d,
        )?
    };
    Ok(Encoded {
        body,
        upstream_model,
        stream: ir.stream,
        d,
        moonshot_search,
    })
}

/// Converts the upstream's response back into the client's protocol.
pub(crate) async fn respond(
    req: &Incoming<'_>,
    upstream: &Upstream,
    wire: Protocol,
    enc: Encoded,
    resp: reqwest::Response,
    mut log: RequestLog,
) -> Result<Response, RelayError> {
    let client = req.protocol;
    let model = req.model.as_str();
    let Encoded {
        stream,
        mut d,
        moonshot_search,
        ..
    } = enc;
    let status = StatusCode::from_u16(resp.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
    log.status = status.as_u16();
    let mut out_headers = forward_response_headers(resp.headers());
    out_headers.insert(
        "x-fastllm-conversion",
        HeaderValue::from_str(&format!("{}->{}", client.as_str(), wire.as_str()))
            .unwrap_or(HeaderValue::from_static("converted")),
    );

    if !status.is_success() {
        let (log, bytes) = log.read_body(req, resp).await?;
        wait_for_finalization(log.finish(Usage::default(), StreamEnd::Complete)).await?;
        return Ok(build(status, out_headers, Body::from(bytes)));
    }

    let created = unix_secs();
    if stream && is_sse(resp.headers()) {
        out_headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("text/event-stream"),
        );
        out_headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
        let mut converter =
            StreamConverter::new(client, wire, upstream.provider, model, created, d);
        if moonshot_search {
            converter.searches = Some(Default::default());
        }
        let events = sse_events(
            resp.bytes_stream().map_err(std::io::Error::other),
            req.claude_safeguards && wire == Protocol::OpenAiChat,
        );
        let settlement = StreamSettlement::new(&log);
        let body = ConvertedStream {
            inner: Box::pin(events),
            conv: converter,
            log: Some(log),
            done: false,
            metrics: req.metrics.clone(),
            settlement: settlement.clone(),
        };
        return Ok(build(status, out_headers, settlement.body(body)));
    }

    let (mut log, bytes) = log.read_body(req, resp).await?;
    let converted = if moonshot_search {
        encode_moonshot_response(&bytes, model, &mut d)
    } else {
        decode_response(wire, &bytes, &mut d).and_then(|mut ir_resp| {
            upstream.provider.retag_response(&mut ir_resp, wire);
            let encoded = encode_response(client, &ir_resp, model, created, &mut d)?;
            Ok((encoded, ir_resp.usage))
        })
    };
    let (encoded, converted_usage) = match converted {
        Ok(converted) => converted,
        Err(error) => {
            log.failed(req, error.status().as_u16()).await;
            return Err(error);
        }
    };
    report(&req.metrics, &d, client, wire);
    log.response_bytes = bytes.len() as u64;
    // Billed from the upstream body with the passthrough reader, which
    // sees fields the IR does not carry (audio tokens, web searches).
    let mut usage = fastllm_protocol::relay::response_usage(wire, &bytes)
        .filter(Usage::has_tokens)
        .unwrap_or(converted_usage);
    if moonshot_search {
        usage.web_searches = converted_usage.web_searches;
    }
    wait_for_finalization(log.finish(usage, StreamEnd::Complete)).await?;
    out_headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    Ok(build(status, out_headers, Body::from(encoded)))
}

fn encode_moonshot_response(
    body: &[u8],
    model: &str,
    d: &mut Diagnostics,
) -> Result<(Bytes, Usage), RelayError> {
    let upstream: r::Response = serde_json::from_slice(body).map_err(|error| {
        UpstreamError::new(
            UpstreamFailure::InvalidResponse,
            format!("invalid Moonshot response: {error}"),
        )
    })?;
    let mut ir = cr::decode_response(&upstream, d);
    let mut seen = std::collections::HashSet::new();
    let search_blocks: Vec<_> = upstream
        .output
        .iter()
        .filter_map(moonshot_search::completed_item)
        .filter_map(|item| {
            let id = item["id"].as_str()?;
            seen.insert(id).then(|| moonshot_search::blocks(item, id))
        })
        .flatten()
        .collect();
    ir.usage.web_searches = seen.len() as u64;
    let mut client = ca::encode_response(&ir, model, d);
    client.content.splice(..0, search_blocks);
    let encoded = serde_json::to_vec(&client).map_err(RelayError::internal)?;
    Ok((Bytes::from(encoded), ir.usage))
}

fn build(status: StatusCode, headers: HeaderMap, body: Body) -> Response {
    let mut r = Response::new(body);
    *r.status_mut() = status;
    *r.headers_mut() = headers;
    r
}

/// Logs a conversion's diagnostics and counts them by code.
fn report(metrics: &crate::metrics::Metrics, d: &Diagnostics, client: Protocol, wire: Protocol) {
    for x in &d.0 {
        tracing::debug!(client = client.as_str(), wire = wire.as_str(), code = x.code, path = %x.path, detail = %x.detail, "conversion");
    }
    let codes: Vec<&'static str> = d.0.iter().map(|x| x.code).collect();
    metrics.diagnostics(client.as_str(), wire.as_str(), &codes);
}

fn bad_request(e: impl std::fmt::Display) -> RelayError {
    RelayError::BadRequest(e.to_string())
}

// ---------------------------------------------------------------------------
// Request / response dispatch by protocol
// ---------------------------------------------------------------------------

/// `model` and `stream` matter only for Gemini, which carries them in the
/// URL; the other protocols have them in the body.
fn decode_request(
    client: Protocol,
    wire: Protocol,
    body: &[u8],
    model: &str,
    stream: bool,
    d: &mut Diagnostics,
) -> Result<ir::Request, RelayError> {
    match client {
        Protocol::Anthropic => {
            let req: a::MessagesRequest = serde_json::from_slice(body).map_err(bad_request)?;
            ca::decode_request(&req, wire, d).map_err(bad_request)
        }
        Protocol::OpenAiChat => {
            let req: o::ChatCompletionRequest =
                serde_json::from_slice(body).map_err(bad_request)?;
            co::decode_request(&req, wire, d).map_err(bad_request)
        }
        Protocol::OpenAiResponses => {
            let req: r::ResponsesRequest = serde_json::from_slice(body).map_err(bad_request)?;
            cr::decode_request(&req, wire, d).map_err(bad_request)
        }
        Protocol::OpenAiEmbeddings | Protocol::Rerank => {
            unreachable!("routing excludes conversion for this endpoint")
        }
        Protocol::Gemini => {
            let req: g::GenerateContentRequest =
                serde_json::from_slice(body).map_err(bad_request)?;
            cg::decode_request(&req, model, stream, wire, d).map_err(bad_request)
        }
    }
}

fn encode_request(
    ir: &ir::Request,
    wire: Protocol,
    model: &str,
    client: Protocol,
    provider: Provider,
    d: &mut Diagnostics,
) -> Result<Bytes, RelayError> {
    let json = match wire {
        Protocol::Anthropic => {
            let mut req = ca::encode_request(ir, model, client, d).map_err(bad_request)?;
            provider.patch_anthropic(&mut req, ir, d);
            serde_json::to_vec(&req)
        }
        Protocol::OpenAiChat => {
            let mut req = co::encode_request(ir, model, client, d).map_err(bad_request)?;
            provider.patch_chat(&mut req, ir, d);
            serde_json::to_vec(&req)
        }
        Protocol::OpenAiResponses => {
            serde_json::to_vec(&cr::encode_request(ir, model, client, d).map_err(bad_request)?)
        }
        Protocol::OpenAiEmbeddings | Protocol::Rerank => {
            unreachable!("routing excludes conversion for this endpoint")
        }
        Protocol::Gemini => {
            serde_json::to_vec(&cg::encode_request(ir, client, d).map_err(bad_request)?)
        }
    };
    json.map(Bytes::from).map_err(RelayError::internal)
}

fn decode_response(
    wire: Protocol,
    body: &[u8],
    d: &mut Diagnostics,
) -> Result<ir::Response, RelayError> {
    let invalid = |e: serde_json::Error| {
        RelayError::from(UpstreamError::new(
            UpstreamFailure::InvalidResponse,
            format!("invalid {} response: {e}", wire.as_str()),
        ))
    };
    match wire {
        Protocol::Anthropic => Ok(ca::decode_response(
            &serde_json::from_slice(body).map_err(invalid)?,
            d,
        )),
        Protocol::OpenAiChat => Ok(co::decode_response(
            &serde_json::from_slice(body).map_err(invalid)?,
            d,
        )),
        Protocol::OpenAiResponses => Ok(cr::decode_response(
            &serde_json::from_slice(body).map_err(invalid)?,
            d,
        )),
        Protocol::OpenAiEmbeddings | Protocol::Rerank => {
            unreachable!("routing excludes conversion for this endpoint")
        }
        Protocol::Gemini => Ok(cg::decode_response(
            &serde_json::from_slice(body).map_err(invalid)?,
            d,
        )),
    }
}

fn encode_response(
    client: Protocol,
    ir: &ir::Response,
    model: &str,
    created: i64,
    d: &mut Diagnostics,
) -> Result<Bytes, RelayError> {
    let json = match client {
        Protocol::Anthropic => serde_json::to_vec(&ca::encode_response(ir, model, d)),
        Protocol::OpenAiChat => serde_json::to_vec(&co::encode_response(ir, model, created, d)),
        Protocol::OpenAiResponses => {
            serde_json::to_vec(&cr::encode_response(ir, model, created, d))
        }
        Protocol::OpenAiEmbeddings | Protocol::Rerank => {
            unreachable!("routing excludes conversion for this endpoint")
        }
        Protocol::Gemini => serde_json::to_vec(&cg::encode_response(ir, model, d)),
    };
    json.map(Bytes::from).map_err(RelayError::internal)
}

// ---------------------------------------------------------------------------
// Streaming
// ---------------------------------------------------------------------------

/// Splits an SSE byte stream into `data:` payloads (ignoring `event:`,
/// comments and keep-alives, and the OpenAI `[DONE]` sentinel).
fn sse_events<S>(bytes: S, require_done: bool) -> impl Stream<Item = Result<Bytes, std::io::Error>>
where
    S: Stream<Item = Result<Bytes, std::io::Error>> + Send + 'static,
{
    futures::stream::unfold(
        (Box::pin(bytes), Vec::<u8>::new(), false, require_done),
        |(mut s, mut buf, mut eof, mut missing_done)| async move {
            loop {
                if let Some(nl) = memchr::memchr(b'\n', &buf) {
                    let line: Vec<u8> = buf.drain(..=nl).collect();
                    let line = line.strip_suffix(b"\n").unwrap_or(&line);
                    let line = line.strip_suffix(b"\r").unwrap_or(line);
                    if let Some(data) = line.strip_prefix(b"data:") {
                        let data = data.strip_prefix(b" ").unwrap_or(data);
                        if data == b"[DONE]" {
                            missing_done = false;
                        } else if !data.is_empty() {
                            return Some((
                                Ok(Bytes::copy_from_slice(data)),
                                (s, buf, eof, missing_done),
                            ));
                        }
                    }
                    continue;
                }
                if eof {
                    if buf.is_empty() {
                        if missing_done {
                            return Some((
                                Err(std::io::Error::other("Chat stream ended before [DONE]")),
                                (s, buf, eof, false),
                            ));
                        }
                        return None;
                    }
                    buf.push(b'\n');
                    continue;
                }
                match s.next().await {
                    Some(Ok(chunk)) => buf.extend_from_slice(&chunk),
                    Some(Err(e)) => return Some((Err(e), (s, buf, true, false))),
                    None => eof = true,
                }
            }
        },
    )
}

/// Upstream decoder for one stream.
enum Decoder {
    Anthropic(ca::StreamDecoder),
    Chat(co::StreamDecoder),
    Responses(cr::StreamDecoder),
    Gemini(cg::StreamDecoder),
}

/// Client encoder for one stream.
enum Encoder {
    Anthropic(ca::StreamEncoder),
    Chat(co::StreamEncoder),
    Responses(cr::StreamEncoder),
    Gemini(cg::StreamEncoder),
}

/// Upstream decoder + client encoder for one stream.
struct StreamConverter {
    client: Protocol,
    wire: Protocol,
    provider: Provider,
    d: Diagnostics,
    dec: Decoder,
    enc: Encoder,
    usage: Usage,
    /// The upstream events read with the passthrough reader, for billing.
    billed: Usage,
    searches: Option<std::collections::HashSet<String>>,
}

impl StreamConverter {
    fn new(
        client: Protocol,
        wire: Protocol,
        provider: Provider,
        model: &str,
        created: i64,
        d: Diagnostics,
    ) -> Self {
        let dec = match wire {
            Protocol::Anthropic => Decoder::Anthropic(ca::StreamDecoder::default()),
            Protocol::OpenAiResponses => Decoder::Responses(cr::StreamDecoder::default()),
            Protocol::OpenAiChat => Decoder::Chat(co::StreamDecoder::default()),
            Protocol::OpenAiEmbeddings | Protocol::Rerank => {
                unreachable!("routing excludes conversion for this endpoint")
            }
            Protocol::Gemini => Decoder::Gemini(cg::StreamDecoder::default()),
        };
        let enc = match client {
            Protocol::Anthropic => Encoder::Anthropic(ca::StreamEncoder::new(model)),
            Protocol::OpenAiResponses => Encoder::Responses(cr::StreamEncoder::new(model, created)),
            Protocol::OpenAiChat => Encoder::Chat(co::StreamEncoder::new(model, created)),
            Protocol::OpenAiEmbeddings | Protocol::Rerank => {
                unreachable!("routing excludes conversion for this endpoint")
            }
            Protocol::Gemini => Encoder::Gemini(cg::StreamEncoder::new(model)),
        };
        Self {
            client,
            wire,
            provider,
            d,
            dec,
            enc,
            usage: Usage::default(),
            billed: Usage::default(),
            searches: None,
        }
    }

    /// One upstream `data:` payload -> client SSE bytes.
    fn feed(&mut self, data: &[u8]) -> Vec<u8> {
        // Billing reads the upstream's own events, with the reader the
        // passthrough path uses: it sees fields the IR does not carry
        // (audio tokens, web searches).
        if let Some(u) = fastllm_protocol::relay::stream_event_usage(self.wire, data) {
            self.billed.merge(u);
        }
        self.billed.client_web_fetches +=
            fastllm_protocol::relay::stream_client_web_fetch(self.wire, data);
        let invalid = |e: serde_json::Error| {
            vec![Event::Error {
                message: format!("invalid upstream event: {e}"),
            }]
        };
        let mut out = Vec::new();
        let mut events = match &mut self.dec {
            Decoder::Anthropic(dec) => match serde_json::from_slice::<a::StreamEvent>(data) {
                Ok(ev) => dec.decode(&ev, &mut self.d),
                Err(e) => invalid(e),
            },
            Decoder::Chat(dec) => match serde_json::from_slice::<o::ChatCompletionChunk>(data) {
                Ok(c) => dec.decode(&c, &mut self.d),
                Err(e) => invalid(e),
            },
            Decoder::Responses(dec) => match serde_json::from_slice::<r::StreamEvent>(data) {
                Ok(ev) => {
                    if let (Some(seen), Encoder::Anthropic(enc)) =
                        (&mut self.searches, &mut self.enc)
                    {
                        let items = match &ev {
                            r::StreamEvent::OutputItemDone(event) => {
                                std::slice::from_ref(&event.item)
                            }
                            r::StreamEvent::Completed(event)
                            | r::StreamEvent::Incomplete(event)
                            | r::StreamEvent::Failed(event) => event.response.output.as_slice(),
                            _ => &[],
                        };
                        for item in items.iter().filter_map(moonshot_search::completed_item) {
                            if let Some(id) = item["id"].as_str()
                                && seen.insert(id.to_owned())
                            {
                                for block in moonshot_search::blocks(item, id) {
                                    for event in enc.complete_block(block) {
                                        write_anthropic(&mut out, &event);
                                    }
                                }
                            }
                        }
                        self.billed.web_searches = seen.len() as u64;
                    }
                    dec.decode(&ev, &mut self.d)
                }
                Err(e) => invalid(e),
            },
            Decoder::Gemini(dec) => {
                match serde_json::from_slice::<g::GenerateContentResponse>(data) {
                    Ok(c) => dec.decode(&c, &mut self.d),
                    Err(e) => invalid(e),
                }
            }
        };
        if let Some(seen) = &self.searches {
            for event in &mut events {
                if let Event::Usage(usage) = event {
                    usage.web_searches = seen.len() as u64;
                }
            }
        }
        out.extend(self.emit(events));
        out
    }

    /// Closing events once the upstream stream has ended.
    fn finish(&mut self) -> Vec<u8> {
        let tail = match &mut self.dec {
            Decoder::Chat(dec) => dec.finish(),
            Decoder::Gemini(dec) => dec.finish(),
            Decoder::Anthropic(_) | Decoder::Responses(_) => Vec::new(),
        };
        let mut out = self.emit(tail);
        match &mut self.enc {
            Encoder::Anthropic(enc) => enc
                .finish()
                .iter()
                .for_each(|e| write_anthropic(&mut out, e)),
            Encoder::Responses(enc) => enc
                .finish()
                .iter()
                .for_each(|e| write_responses(&mut out, e)),
            Encoder::Chat(enc) => {
                enc.finish().iter().for_each(|c| write_data(&mut out, c));
                out.extend_from_slice(b"data: [DONE]\n\n");
            }
            // Gemini streams end without a sentinel.
            Encoder::Gemini(enc) => enc.finish().iter().for_each(|c| write_data(&mut out, c)),
        }
        out
    }

    fn emit(&mut self, events: Vec<Event>) -> Vec<u8> {
        let mut out = Vec::new();
        for mut ev in events {
            self.provider.retag_event(&mut ev, self.wire);
            if let Event::Usage(u) = &ev {
                self.usage.merge(*u);
            }
            match &mut self.enc {
                Encoder::Anthropic(enc) => enc
                    .encode(ev, &mut self.d)
                    .iter()
                    .for_each(|e| write_anthropic(&mut out, e)),
                Encoder::Responses(enc) => enc
                    .encode(ev, &mut self.d)
                    .iter()
                    .for_each(|e| write_responses(&mut out, e)),
                Encoder::Chat(enc) => enc
                    .encode(ev, &mut self.d)
                    .iter()
                    .for_each(|c| write_data(&mut out, c)),
                Encoder::Gemini(enc) => enc
                    .encode(ev, &mut self.d)
                    .iter()
                    .for_each(|c| write_data(&mut out, c)),
            }
        }
        out
    }
}

/// `event: <type>` + `data: <json>`, as the Responses SDKs expect.
fn write_responses(out: &mut Vec<u8>, e: &r::StreamEvent) {
    // The tag is the event type; read it from the serialized form rather
    // than repeating 26 variant names.
    let Ok(v) = serde_json::to_value(e) else {
        return;
    };
    if let Some(t) = v.get("type").and_then(serde_json::Value::as_str) {
        out.extend_from_slice(b"event: ");
        out.extend_from_slice(t.as_bytes());
        out.push(b'\n');
    }
    write_data(out, &v);
}

/// `event: <type>` + `data: <json>`, as Anthropic clients expect.
fn write_anthropic(out: &mut Vec<u8>, e: &a::StreamEvent) {
    let name = match e {
        a::StreamEvent::MessageStart { .. } => "message_start",
        a::StreamEvent::ContentBlockStart { .. } => "content_block_start",
        a::StreamEvent::ContentBlockDelta { .. } => "content_block_delta",
        a::StreamEvent::ContentBlockStop { .. } => "content_block_stop",
        a::StreamEvent::MessageDelta { .. } => "message_delta",
        a::StreamEvent::MessageStop { .. } => "message_stop",
        a::StreamEvent::Ping { .. } => "ping",
        a::StreamEvent::Error { .. } => "error",
        a::StreamEvent::Other(_) => "message",
    };
    out.extend_from_slice(b"event: ");
    out.extend_from_slice(name.as_bytes());
    out.push(b'\n');
    write_data(out, e);
}

fn write_data<T: serde::Serialize>(out: &mut Vec<u8>, v: &T) {
    out.extend_from_slice(b"data: ");
    // Wire types always serialize; a failure would be a bug, not input.
    let _ = serde_json::to_writer(&mut *out, v);
    out.extend_from_slice(b"\n\n");
}

/// The converted client stream. Ends the log entry exactly once, however
/// the stream ends.
struct ConvertedStream {
    inner: Pin<Box<dyn Stream<Item = Result<Bytes, std::io::Error>> + Send>>,
    conv: StreamConverter,
    log: Option<RequestLog>,
    done: bool,
    metrics: std::sync::Arc<crate::metrics::Metrics>,
    settlement: StreamSettlement,
}

impl ConvertedStream {
    fn end(&mut self, how: StreamEnd) {
        if let Some(log) = self.log.take() {
            report(
                &self.metrics,
                &self.conv.d,
                self.conv.client,
                self.conv.wire,
            );
            // The upstream's events, read for billing; the IR's usage when
            // they carried none.
            let mut usage = if self.conv.billed.has_tokens() {
                self.conv.billed
            } else {
                self.conv.usage
            };
            if self.conv.searches.is_some() {
                usage.web_searches = self.conv.billed.web_searches;
            }
            self.settlement.record(log.finish(usage, how));
        }
    }
}

impl Stream for ConvertedStream {
    type Item = Result<Bytes, std::io::Error>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        loop {
            if self.done {
                return Poll::Ready(None);
            }
            match self.inner.as_mut().poll_next(cx) {
                Poll::Ready(Some(Ok(data))) => {
                    let content =
                        fastllm_protocol::relay::stream_event_content_bytes(self.conv.wire, &data);
                    if let Some(log) = self.log.as_mut() {
                        log.response_bytes += content;
                    }
                    let out = self.conv.feed(&data);
                    if !out.is_empty() {
                        return Poll::Ready(Some(Ok(Bytes::from(out))));
                    }
                }
                Poll::Ready(Some(Err(e))) => {
                    self.done = true;
                    self.end(StreamEnd::UpstreamError);
                    return Poll::Ready(Some(Err(e)));
                }
                Poll::Ready(None) => {
                    self.done = true;
                    let out = self.conv.finish();
                    self.end(StreamEnd::Complete);
                    return Poll::Ready(Some(Ok(Bytes::from(out))));
                }
                Poll::Pending => return Poll::Pending,
            }
        }
    }
}

impl Drop for ConvertedStream {
    fn drop(&mut self) {
        self.end(StreamEnd::ClientGone);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    #[tokio::test]
    async fn managed_chat_conversion_requires_the_upstream_done_event() {
        for (tail, completion_expected) in [("", false), ("data: [DONE]\n\n", true)] {
            let bytes = Bytes::from(format!("data: {{\"choices\":[]}}\n\n{tail}"));
            let events = sse_events(futures::stream::iter([Ok(bytes)]), true)
                .collect::<Vec<_>>()
                .await;
            assert_eq!(events.iter().filter(|event| event.is_ok()).count(), 1);
            assert_eq!(
                events.iter().all(|event| event.is_ok()),
                completion_expected
            );
        }
    }

    fn search_item() -> Value {
        json!({
            "type": "web_search_call",
            "id": "ws_kimi",
            "status": "completed",
            "action": {"type": "search", "query": "Los Angeles weather", "sources": [
                {"type": "url", "title": "National Weather Service", "url": "https://weather.gov/"}
            ]}
        })
    }

    fn completed_response() -> Value {
        json!({
            "id": "resp_kimi",
            "object": "response",
            "model": "kimi-k3",
            "created_at": 1,
            "status": "completed",
            "output": [search_item(), {
                "type": "message", "id": "msg_answer", "role": "assistant", "content": [
                    {"type": "output_text", "text": "Weather update", "annotations": []}
                ]
            }],
            "usage": {"input_tokens": 10, "output_tokens": 4, "total_tokens": 14}
        })
    }

    #[test]
    fn moonshot_search_returns_anthropic_blocks_and_billable_usage() {
        let bytes = serde_json::to_vec(&completed_response()).unwrap();
        let (answer, usage) =
            encode_moonshot_response(&bytes, "kimi-alias", &mut Diagnostics::default()).unwrap();
        let answer: Value = serde_json::from_slice(&answer).unwrap();
        assert_eq!(answer["model"], "kimi-alias");
        assert_eq!(answer["content"][0]["type"], "server_tool_use");
        assert_eq!(
            answer["content"][0]["input"]["query"],
            "Los Angeles weather"
        );
        assert_eq!(answer["content"][1]["type"], "web_search_tool_result");
        assert_eq!(
            answer["content"][0]["id"],
            answer["content"][1]["tool_use_id"]
        );
        assert_eq!(
            answer["content"][1]["content"][0]["url"],
            "https://weather.gov/"
        );
        assert_eq!(answer["content"][2]["text"], "Weather update");
        assert_eq!(answer["usage"]["server_tool_use"]["web_search_requests"], 1);
        assert_eq!((usage.input, usage.output, usage.web_searches), (10, 4, 1));

        let mut replay: a::MessagesRequest = serde_json::from_value(json!({
            "model": "kimi-k3", "max_tokens": 64,
            "messages": [{"role": "assistant", "content": answer["content"]}, {
                "role": "user", "content": "What about tomorrow?"
            }]
        }))
        .unwrap();
        assert!(moonshot_search::replay_history(&mut replay));
        let history = serde_json::to_value(replay).unwrap();
        assert!(
            history["messages"][0]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("https://weather.gov/")
        );
    }

    #[test]
    fn moonshot_search_stream_reports_each_completion_once() {
        let mut converter = StreamConverter::new(
            Protocol::Anthropic,
            Protocol::OpenAiResponses,
            Provider::Generic,
            "kimi-k3",
            1,
            Diagnostics::default(),
        );
        converter.searches = Some(Default::default());
        let mut response = completed_response();
        response["output"] = json!([]);
        response["status"] = json!("in_progress");
        response["usage"] = Value::Null;
        let events = [
            json!({"type": "response.created", "sequence_number": 0, "response": response}),
            json!({"type": "response.output_item.done", "sequence_number": 1, "output_index": 0, "item": search_item()}),
            json!({"type": "response.completed", "sequence_number": 2, "response": completed_response()}),
        ];
        let mut output = Vec::new();
        for event in events {
            output.extend(converter.feed(&serde_json::to_vec(&event).unwrap()));
        }
        output.extend(converter.finish());
        let output = String::from_utf8(output).unwrap();
        assert_eq!(
            output
                .matches("\"type\":\"web_search_tool_result\"")
                .count(),
            1
        );
        assert!(output.contains("\"type\":\"input_json_delta\""));
        assert!(output.contains("\"web_search_requests\":1"));
        assert_eq!(
            (
                converter.billed.input,
                converter.billed.output,
                converter.billed.web_searches
            ),
            (10, 4, 1)
        );
    }

    #[test]
    fn moonshot_search_maps_claude_tools_and_allowlist() {
        let mut request: a::MessagesRequest = serde_json::from_value(json!({
            "model": "kimi-alias", "max_tokens": 2000, "stream": true,
            "messages": [{"role": "user", "content": "Los Angeles weather"}],
            "tools": [
                {"type": "web_search_20250305", "name": "web_search", "max_uses": 5, "allowed_domains": ["weather.gov"]},
                {"name": "local_tool", "input_schema": {"type": "object"}}
            ]
        })).unwrap();
        let search = moonshot_search::take_tool(&mut request).unwrap().unwrap();
        let mut d = Diagnostics::default();
        let ir = ca::decode_request(&request, Protocol::OpenAiResponses, &mut d).unwrap();
        let mut responses =
            cr::encode_request(&ir, "kimi-k3", Protocol::Anthropic, &mut d).unwrap();
        moonshot_search::configure(&mut responses, search);
        let body = serde_json::to_value(responses).unwrap();
        assert_eq!(body["model"], "kimi-k3");
        assert_eq!(body["stream"], true);
        assert_eq!(body["tools"][0]["name"], "local_tool");
        assert_eq!(
            body["tools"][1],
            json!({"type": "web_search", "filters": {"allowed_domains": ["weather.gov"]}})
        );
        assert_eq!(body["include"], json!(["web_search_call.action.sources"]));

        let mut blocked = serde_json::from_value(json!({
            "model": "kimi-k3", "max_tokens": 64, "messages": [],
            "tools": [{"type": "web_search_20250305", "name": "web_search", "blocked_domains": ["example.org"]}]
        })).unwrap();
        assert!(moonshot_search::take_tool(&mut blocked).is_err());
    }
}
