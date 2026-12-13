//! Holds back the start of a streamed answer until it has really started,
//! so a stream that fails before any content can still be retried on
//! another upstream without the client noticing.
//!
//! Upstreams sometimes answer `200 text/event-stream` and then fail: an
//! error event in place of an answer, a connection that drops, or silence.
//! Once a byte has gone to the client the answer is theirs and cannot be
//! retried, so [`open`] reads the upstream's events, holding them, until
//! one carries content (text, a tool call, reasoning, the end of the
//! answer; see `fastllm_protocol::relay::stream_event_start`). Then it
//! hands back a response that replays what it held and continues the
//! stream as it was. Failing before that, it reports why, and the retry
//! loop moves on. This is llmrelay's approach (`reliability/executor.go`).
//!
//! What is held is bounded ([`MAX_HELD`]); past it the stream counts as
//! started. The wait for content is bounded by the upstream's first-byte
//! timeout, since a model that has not begun answering by then is no
//! better than one that never sent headers.

use std::time::Duration;

use bytes::{Bytes, BytesMut};
use fastllm_protocol::relay::{Protocol, StreamStart, stream_event_start};
use futures::StreamExt;

/// Most bytes held back before a stream counts as started anyway.
const MAX_HELD: usize = 256 * 1024;

/// Why a stream failed before it started.
#[derive(Debug)]
pub(crate) enum NotStarted {
    /// The upstream sent an error event first; its bytes, to forward if
    /// nothing else answers.
    Error(Bytes),
    /// The body broke off, or ended, before any content.
    Broken,
    /// No content within the deadline.
    Timeout,
}

/// Reads the start of `upstream`'s event stream (of `protocol`) until it
/// carries content, within `deadline`. On success, returns a response
/// equivalent to `upstream` from its first byte.
pub(crate) async fn open(
    answer: reqwest::Response,
    protocol: Protocol,
    deadline: Duration,
) -> Result<reqwest::Response, NotStarted> {
    let status = answer.status();
    let version = answer.version();
    let headers = answer.headers().clone();
    let mut body = answer.bytes_stream();
    let mut held = BytesMut::new();
    // Where the next unread line starts in `held`.
    let mut scanned = 0;
    let started = tokio::time::timeout(deadline, async {
        loop {
            match body.next().await {
                Some(Ok(chunk)) => held.extend_from_slice(&chunk),
                Some(Err(_)) => return Err(NotStarted::Broken),
                None => {
                    // Ended without content: an error event, if one came,
                    // else nothing worth forwarding.
                    return Err(NotStarted::Broken);
                }
            }
            while let Some(nl) = held[scanned..].iter().position(|b| *b == b'\n') {
                let line = &held[scanned..scanned + nl];
                scanned += nl + 1;
                let Some(data) = line.strip_prefix(b"data:") else {
                    continue;
                };
                match stream_event_start(protocol, data) {
                    StreamStart::Wait => {}
                    StreamStart::Started => return Ok(()),
                    StreamStart::Failed => {
                        return Err(NotStarted::Error(held.clone().freeze()));
                    }
                }
            }
            if held.len() >= MAX_HELD {
                return Ok(());
            }
        }
    })
    .await;
    match started {
        Err(_) => Err(NotStarted::Timeout),
        Ok(Err(e)) => Err(e),
        Ok(Ok(())) => {
            let prefix = futures::stream::once(async move { Ok(held.freeze()) });
            let rest = body.map(|r| r.map_err(std::io::Error::other));
            let mut rebuilt =
                axum::http::Response::new(reqwest::Body::wrap_stream(prefix.chain(rest)));
            *rebuilt.status_mut() = status;
            *rebuilt.version_mut() = version;
            *rebuilt.headers_mut() = headers;
            Ok(reqwest::Response::from(rebuilt))
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn sse(chunks: Vec<Result<&'static str, &'static str>>) -> reqwest::Response {
        let s = futures::stream::iter(chunks.into_iter().map(|c| {
            c.map(|s: &'static str| Bytes::from_static(s.as_bytes()))
                .map_err(|e| std::io::Error::other(e.to_owned()))
        }));
        let mut r = axum::http::Response::new(reqwest::Body::wrap_stream(s));
        r.headers_mut()
            .insert("content-type", "text/event-stream".parse().unwrap());
        reqwest::Response::from(r)
    }

    #[tokio::test]
    async fn content_releases_everything_held_and_the_rest() {
        let r = sse(vec![
            Ok("data: {\"choices\":[{\"delta\":{\"role\":\"assistant\"}}]}\n\n"),
            Ok("data: {\"choices\":[{\"delta\":{\"cont"),
            Ok("ent\":\"Hi\"}}]}\n\n"),
            Ok("data: [DONE]\n\n"),
        ]);
        let r = open(r, Protocol::OpenAiChat, Duration::from_secs(5))
            .await
            .unwrap();
        assert_eq!(r.headers()["content-type"], "text/event-stream");
        let text = r.text().await.unwrap();
        assert!(
            text.starts_with("data: {\"choices\":[{\"delta\":{\"role\""),
            "{text}"
        );
        assert!(
            text.contains("\"Hi\"") && text.ends_with("[DONE]\n\n"),
            "{text}"
        );
    }

    #[tokio::test]
    async fn failures_before_content_are_reported() {
        let err = sse(vec![Ok(
            "event: error\ndata: {\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\"}}\n\n",
        )]);
        assert!(matches!(
            open(err, Protocol::Anthropic, Duration::from_secs(5)).await,
            Err(NotStarted::Error(b)) if b.starts_with(b"event: error")
        ));
        let broken = sse(vec![
            Ok("data: {\"type\":\"message_start\",\"message\":{}}\n\n"),
            Err("reset"),
        ]);
        assert!(matches!(
            open(broken, Protocol::Anthropic, Duration::from_secs(5)).await,
            Err(NotStarted::Broken)
        ));
        let empty = sse(vec![]);
        assert!(matches!(
            open(empty, Protocol::OpenAiChat, Duration::from_secs(5)).await,
            Err(NotStarted::Broken)
        ));
    }

    #[tokio::test]
    async fn silence_times_out() {
        let s = futures::stream::pending::<Result<Bytes, std::io::Error>>();
        let r = reqwest::Response::from(axum::http::Response::new(reqwest::Body::wrap_stream(s)));
        assert!(matches!(
            open(r, Protocol::OpenAiChat, Duration::from_millis(50)).await,
            Err(NotStarted::Timeout)
        ));
    }
}
