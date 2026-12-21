//! Server-sent events pass-through.
//!
//! [`UsageTap`] wraps the upstream byte stream. Every chunk is forwarded to
//! the client unchanged, as soon as it arrives. In parallel, the tap splits
//! the stream into SSE lines and hands each `data:` payload to
//! [`stream_event_usage`] so the response can be billed without parsing or
//! re-encoding the events themselves.

use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};

use axum::body::Body;
use bytes::Bytes;
use fastllm_protocol::relay::{Protocol, Usage, stream_event_content_bytes, stream_event_usage};
use futures::{Stream, StreamExt};
use tokio::task::JoinHandle;

use super::log::RequestLog;
use super::minimax_search::SearchMeter;
use crate::error::RelayError;

/// Lets the synchronous stream callbacks start settlement, and delays the
/// terminal frame or EOF until the charge and usage have been recorded.
pub(super) type Finalization = JoinHandle<Result<(), RelayError>>;
#[derive(Clone, Default)]
pub(super) struct StreamSettlement(Option<Arc<Mutex<Option<Finalization>>>>);

impl StreamSettlement {
    pub(super) fn new(log: &RequestLog) -> Self {
        if log
            .admission
            .as_ref()
            .is_some_and(crate::rate_limit::Admission::needs_async_settlement)
            || log.has_durable_log()
            || matches!(
                log.reservation,
                Some(crate::billing::Reservation::Shared(_))
            )
        {
            Self(Some(Arc::default()))
        } else {
            Self::default()
        }
    }

    pub(super) fn is_enabled(&self) -> bool {
        self.0.is_some()
    }

    pub(super) fn record(&self, task: Option<Finalization>) {
        if let Some(pending) = &self.0 {
            *pending
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = task;
        }
    }

    pub(super) fn body(
        self,
        stream: impl Stream<Item = Result<Bytes, std::io::Error>> + Send + 'static,
    ) -> Body {
        let Some(pending) = self.0 else {
            return Body::from_stream(stream);
        };
        Body::from_stream(futures::stream::unfold(
            Some((Box::pin(stream), pending)),
            |state| async move {
                let (mut stream, pending) = state?;
                let next = stream.next().await;
                let task = pending
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .take();
                if let Err(error) = wait_for_finalization(task).await {
                    return Some((Err(std::io::Error::other(error)), None));
                }
                next.map(|frame| (frame, Some((stream, pending))))
            },
        ))
    }
}

pub(super) async fn wait_for_settlement(task: Option<JoinHandle<()>>) {
    if let Some(task) = task
        && let Err(error) = task.await
    {
        tracing::warn!(%error, "waiting for Redis token settlement failed");
    }
}

pub(super) fn finalize(
    rate: Option<JoinHandle<()>>,
    billing: Option<(
        crate::billing::SharedReservation,
        fastllm_store::RequestLogRecord,
    )>,
    diagnostic: Option<Finalization>,
) -> Option<Finalization> {
    if rate.is_none() && billing.is_none() {
        return diagnostic;
    }
    Some(tokio::spawn(async move {
        let charged = match billing {
            Some((hold, row)) => hold.settle(row).await,
            None => Ok(()),
        };
        wait_for_settlement(rate).await;
        if let Err(error) = &charged {
            tracing::error!(error = %crate::error::Chain(error), "durable settlement failed");
        }
        let logged = wait_for_finalization(diagnostic).await;
        charged.and(logged)
    }))
}

pub(super) async fn wait_for_finalization(task: Option<Finalization>) -> Result<(), RelayError> {
    match task {
        Some(task) => task.await.map_err(RelayError::internal)?,
        None => Ok(()),
    }
}

/// Longest SSE line kept for usage inspection. Events that carry usage are
/// small; anything longer (large deltas, inline images) is forwarded but
/// not inspected, which bounds memory per stream.
const MAX_LINE: usize = 1 << 20;

/// Called once when the stream ends, with the accumulated usage, whether
/// the upstream finished cleanly, and how many bytes of generated content
/// (not of SSE and JSON around it) were relayed, for estimating output
/// the upstream did not report.
pub(crate) type OnFinish = Box<dyn FnOnce(Usage, StreamEnd, u64) + Send>;

/// How a relayed stream ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StreamEnd {
    /// Upstream closed the stream normally.
    Complete,
    /// Upstream returned a read error mid-stream.
    UpstreamError,
    /// The client went away and the stream was dropped early.
    ClientGone,
}

#[derive(Default)]
struct Meter {
    usage: Usage,
    content: u64,
    search: Option<SearchMeter>,
}

impl Meter {
    fn finalize(&self, finish: OnFinish, end: StreamEnd) {
        let usage = self
            .search
            .as_ref()
            .map_or(self.usage, |search| search.finish(self.usage));
        finish(usage, end, self.content);
    }
}

pin_project_lite::pin_project! {
    pub(crate) struct UsageTap<S> {
        #[pin]
        inner: S,
        protocol: Protocol,
        line: Vec<u8>,
        overflow: bool,
        meter: Meter,
        finish_at_terminal: bool,
        on_finish: Option<OnFinish>,
    }

    impl<S> PinnedDrop for UsageTap<S> {
        fn drop(this: Pin<&mut Self>) {
            let this = this.project();
            if let Some(f) = this.on_finish.take() {
                this.meter.finalize(f, StreamEnd::ClientGone);
            }
        }
    }
}

impl<S> UsageTap<S> {
    pub(crate) fn new(inner: S, protocol: Protocol, on_finish: OnFinish) -> Self {
        Self {
            inner,
            protocol,
            line: Vec::with_capacity(512),
            overflow: false,
            meter: Meter::default(),
            finish_at_terminal: false,
            on_finish: Some(on_finish),
        }
    }

    pub(super) fn minimax_search_meter(mut self, enabled: bool) -> Self {
        self.meter.search = enabled.then(SearchMeter::default);
        self
    }

    pub(super) fn finish_at_terminal(mut self, enabled: bool) -> Self {
        self.finish_at_terminal = enabled;
        self
    }
}

/// Feeds `chunk` through the line splitter, updating `usage` for every
/// complete `data:` line.
fn scan(
    protocol: Protocol,
    line: &mut Vec<u8>,
    overflow: &mut bool,
    meter: &mut Meter,
    chunk: &[u8],
    finish_at_terminal: bool,
) -> bool {
    let mut rest = chunk;
    let mut terminal = false;
    while let Some(nl) = memchr::memchr(b'\n', rest) {
        let (head, tail) = rest.split_at(nl);
        rest = &tail[1..];
        if !*overflow {
            let payload = if line.is_empty() {
                head
            } else {
                line.extend_from_slice(head);
                line.as_slice()
            };
            terminal |= inspect(protocol, payload, meter, finish_at_terminal);
        }
        line.clear();
        *overflow = false;
    }
    if !rest.is_empty() && !*overflow {
        if line.len() + rest.len() > MAX_LINE {
            line.clear();
            *overflow = true;
        } else {
            line.extend_from_slice(rest);
        }
    }
    terminal
}

fn inspect(protocol: Protocol, line: &[u8], meter: &mut Meter, finish_at_terminal: bool) -> bool {
    let line = line.strip_suffix(b"\r").unwrap_or(line);
    let Some(data) = line.strip_prefix(b"data:") else {
        return false;
    };
    let data = data.strip_prefix(b" ").unwrap_or(data);
    if let Some(u) = stream_event_usage(protocol, data) {
        meter.usage.merge(u);
    }
    meter.usage.client_web_fetches +=
        fastllm_protocol::relay::stream_client_web_fetch(protocol, data);
    if let Some(search) = &mut meter.search {
        search.observe_event(data);
    }
    meter.content += stream_event_content_bytes(protocol, data);
    finish_at_terminal && terminal_event(protocol, data)
}

fn terminal_event(protocol: Protocol, data: &[u8]) -> bool {
    #[derive(serde::Deserialize)]
    struct Event<'a> {
        #[serde(rename = "type")]
        kind: &'a str,
    }
    match protocol {
        Protocol::OpenAiChat => data.trim_ascii() == b"[DONE]",
        Protocol::OpenAiResponses | Protocol::Anthropic => {
            serde_json::from_slice::<Event<'_>>(data).is_ok_and(|event| match protocol {
                Protocol::Anthropic => event.kind == "message_stop",
                _ => matches!(
                    event.kind,
                    "response.completed" | "response.incomplete" | "response.failed"
                ),
            })
        }
        // Gemini can still report usage after a candidate's finish reason.
        Protocol::Gemini | Protocol::OpenAiEmbeddings | Protocol::Rerank => false,
    }
}

impl<S, E> Stream for UsageTap<S>
where
    S: Stream<Item = Result<Bytes, E>>,
{
    type Item = Result<Bytes, E>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let mut this = self.project();
        match this.inner.as_mut().poll_next(cx) {
            Poll::Ready(Some(Ok(chunk))) => {
                let terminal = scan(
                    *this.protocol,
                    this.line,
                    this.overflow,
                    this.meter,
                    &chunk,
                    *this.finish_at_terminal && this.on_finish.is_some(),
                );
                if terminal && let Some(f) = this.on_finish.take() {
                    this.meter.finalize(f, StreamEnd::Complete);
                }
                Poll::Ready(Some(Ok(chunk)))
            }
            Poll::Ready(Some(Err(e))) => {
                if let Some(f) = this.on_finish.take() {
                    this.meter.finalize(f, StreamEnd::UpstreamError);
                }
                Poll::Ready(Some(Err(e)))
            }
            Poll::Ready(None) => {
                // A final event without a trailing newline.
                if !this.line.is_empty() && !*this.overflow {
                    inspect(*this.protocol, this.line, this.meter, false);
                    this.line.clear();
                }
                if let Some(f) = this.on_finish.take() {
                    this.meter.finalize(f, StreamEnd::Complete);
                }
                Poll::Ready(None)
            }
            Poll::Pending => Poll::Pending,
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::sync::{Arc, Mutex};

    use futures::StreamExt;

    use super::*;

    #[tokio::test]
    async fn a_terminal_frame_waits_for_token_settlement() {
        let settlement = StreamSettlement(Some(Arc::default()));
        let on_finish = settlement.clone();
        let (commit, committed) = tokio::sync::oneshot::channel();
        let terminal = Bytes::from_static(b"data: [DONE]\n\n");
        let stream =
            futures::stream::iter([Ok(terminal.clone())]).chain(futures::stream::pending());
        let tap = UsageTap::new(
            stream,
            Protocol::OpenAiChat,
            Box::new(move |_, end, _| {
                assert_eq!(end, StreamEnd::Complete);
                on_finish.record(Some(tokio::spawn(async move {
                    committed.await.unwrap();
                    Ok(())
                })));
            }),
        )
        .finish_at_terminal(true);
        let mut body = settlement.body(tap).into_data_stream();
        let frame = body.next();
        futures::pin_mut!(frame);
        assert!(futures::poll!(&mut frame).is_pending());
        commit.send(()).unwrap();
        let frame = tokio::time::timeout(std::time::Duration::from_secs(2), frame)
            .await
            .unwrap();
        assert_eq!(frame.unwrap().unwrap(), terminal);
    }

    async fn run(protocol: Protocol, chunks: Vec<&'static str>) -> (Vec<u8>, Usage, StreamEnd) {
        let seen = Arc::new(Mutex::new(None));
        let s = seen.clone();
        let inner = futures::stream::iter(
            chunks
                .into_iter()
                .map(|c| Ok::<_, std::io::Error>(Bytes::from(c))),
        );
        let tap = UsageTap::new(
            inner,
            protocol,
            Box::new(move |u, e, _| *s.lock().unwrap() = Some((u, e))),
        );
        let out: Vec<u8> = tap.map(|c| c.unwrap()).collect::<Vec<_>>().await.concat();
        let (u, e) = seen.lock().unwrap().take().unwrap();
        (out, u, e)
    }

    #[tokio::test]
    async fn forwards_bytes_unchanged_and_bills() {
        // Event boundaries deliberately split across chunks.
        let chunks = vec![
            "data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}],\"usage\":null}\n\nda",
            "ta: {\"choices\":[],\"usage\":{\"prompt_tokens\":19,\"comp",
            "letion_tokens\":10}}\r\n\r\ndata: [DONE]\n\n",
        ];
        let expected: String = chunks.concat();
        let (out, u, end) = run(Protocol::OpenAiChat, chunks).await;
        assert_eq!(out, expected.as_bytes());
        assert_eq!((u.input, u.output), (19, 10));
        assert_eq!(end, StreamEnd::Complete);
    }

    #[tokio::test]
    async fn anthropic_usage_across_events() {
        let chunks = vec![
            "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":10,\"output_tokens\":1}}}\n\n",
            "event: ping\ndata: {\"type\":\"ping\"}\n\n",
            "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{},\"usage\":{\"output_tokens\":42}}\n\n",
        ];
        let (_, u, _) = run(Protocol::Anthropic, chunks).await;
        assert_eq!((u.input, u.output), (10, 42));
    }

    #[tokio::test]
    async fn final_line_without_newline() {
        let (_, u, _) = run(
            Protocol::Gemini,
            vec!["data: {\"usageMetadata\":{\"promptTokenCount\":7,\"candidatesTokenCount\":3}}"],
        )
        .await;
        assert_eq!((u.input, u.output), (7, 3));
    }

    #[tokio::test]
    async fn dropped_stream_reports_client_gone() {
        let seen = Arc::new(Mutex::new(None));
        let s = seen.clone();
        let inner = futures::stream::iter(vec![Ok::<_, std::io::Error>(Bytes::from_static(
            b"data: {}\n\n",
        ))])
        .chain(futures::stream::pending());
        let mut tap = Box::pin(UsageTap::new(
            inner,
            Protocol::OpenAiChat,
            Box::new(move |u, e, _| *s.lock().unwrap() = Some((u, e))),
        ));
        let _ = tap.next().await;
        drop(tap);
        assert_eq!(seen.lock().unwrap().unwrap().1, StreamEnd::ClientGone);
    }

    #[tokio::test]
    async fn minimax_messages_settle_searches_without_counters() {
        let seen = Arc::new(Mutex::new(None));
        let on_finish = seen.clone();
        let inner = futures::stream::iter(vec![Ok::<_, std::io::Error>(Bytes::from_static(
            b"data: {\"type\":\"content_block_start\",\"content_block\":{\"type\":\"server_tool_use\",\"name\":\"web_search\",\"id\":\"one\"}}\n\n\
              data: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":3}}\n\n\
              data: {\"type\":\"message_stop\"}\n\n",
        ))]);
        let tap = UsageTap::new(
            inner,
            Protocol::Anthropic,
            Box::new(move |usage, end, _| {
                *on_finish.lock().unwrap() = Some((usage, end));
            }),
        )
        .minimax_search_meter(true)
        .finish_at_terminal(true);
        let frames = tap.collect::<Vec<_>>().await;
        assert_eq!(frames.len(), 1);
        let (usage, end) = seen.lock().unwrap().unwrap();
        assert_eq!(
            (usage.web_searches, usage.output, end),
            (1, 3, StreamEnd::Complete)
        );
    }

    #[test]
    fn oversized_line_is_skipped_not_buffered() {
        let mut line = Vec::new();
        let mut overflow = false;
        let mut meter = Meter::default();
        let big = vec![b'x'; MAX_LINE + 1];
        scan(
            Protocol::OpenAiChat,
            &mut line,
            &mut overflow,
            &mut meter,
            &big,
            false,
        );
        assert!(line.is_empty() && overflow);
        scan(
            Protocol::OpenAiChat,
            &mut line,
            &mut overflow,
            &mut meter,
            b"\ndata: {\"usage\":{\"prompt_tokens\":1}}\n",
            false,
        );
        assert_eq!(meter.usage.input, 1, "next line is inspected again");
    }
}
