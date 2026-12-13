//! Rewrites the model name in passthrough responses.
//!
//! An upstream may map the client's model name to a different upstream name.
//! The request goes out under the upstream name, and the upstream answers
//! with it in the body (`model` in OpenAI and Anthropic, `modelVersion` in
//! Gemini). The client should see the name it asked for, as with converted
//! responses, which are encoded with the client's name from the start.
//!
//! Only the exact JSON string `"<upstream name>"` is replaced, and only in
//! a field that names the model: every other byte passes through unchanged,
//! including SSE framing (`event:` lines, `\r\n`, comments). When the
//! upstream reports a different model (a vendor's own alias resolved to a
//! dated snapshot, say), the response is left as it is: that name is the
//! truth about what served the request.
//!
//! Unmapped requests never come here, so the common path stays zero-copy.

use std::pin::Pin;
use std::task::{Context, Poll};

use bytes::{Bytes, BytesMut};
use futures::Stream;

/// Fields that carry the model name in some protocol's response.
const KEYS: [&[u8]; 2] = [b"\"model\"", b"\"modelVersion\""];

/// Replaces `"<from>"` with `"<to>"` where it is the value of a model
/// field. Both names are plain JSON strings (quoted, escaped).
#[derive(Debug, Clone)]
pub(crate) struct ModelRename {
    from: Vec<u8>,
    to: Vec<u8>,
}

impl ModelRename {
    /// `None` when there is nothing to do (the names are equal).
    pub(crate) fn new(sent_as: &str, client: &str) -> Option<Self> {
        if sent_as == client {
            return None;
        }
        // serde_json never fails on a &str.
        let quote = |s: &str| serde_json::to_vec(s).unwrap_or_default();
        Some(Self {
            from: quote(sent_as),
            to: quote(client),
        })
    }

    /// Rewrites a complete JSON document or SSE event. Returns `None` when
    /// nothing matched, so the caller can keep the original buffer.
    pub(crate) fn apply(&self, input: &[u8]) -> Option<Vec<u8>> {
        let finder = memchr::memmem::Finder::new(&self.from);
        let mut out: Option<Vec<u8>> = None;
        let mut copied = 0;
        let mut search = 0;
        while let Some(rel) = finder.find(&input[search..]) {
            let at = search + rel;
            search = at + self.from.len();
            if !follows_model_key(&input[..at]) {
                continue;
            }
            let buf = out.get_or_insert_with(|| Vec::with_capacity(input.len() + 16));
            buf.extend_from_slice(&input[copied..at]);
            buf.extend_from_slice(&self.to);
            copied = search;
        }
        let mut buf = out?;
        buf.extend_from_slice(&input[copied..]);
        Some(buf)
    }
}

/// Whether `before` ends with a model key and a colon, allowing JSON
/// whitespace around the colon.
fn follows_model_key(before: &[u8]) -> bool {
    let trimmed = trim_ws_end(before);
    let Some(trimmed) = trimmed.strip_suffix(b":") else {
        return false;
    };
    let trimmed = trim_ws_end(trimmed);
    KEYS.iter().any(|k| trimmed.ends_with(k))
}

fn trim_ws_end(b: &[u8]) -> &[u8] {
    let end = b
        .iter()
        .rposition(|c| !matches!(c, b' ' | b'\t' | b'\n' | b'\r'))
        .map_or(0, |i| i + 1);
    &b[..end]
}

/// Longest SSE event buffered while looking for its end. Model names sit
/// in small start and finish events; a larger event (a big delta, an
/// inline image) is flushed unmodified once it outgrows this.
const MAX_EVENT: usize = 1 << 20;

pin_project_lite::pin_project! {
    /// Applies a [`ModelRename`] to each event of an SSE stream. Events are
    /// cut at blank lines (`\n\n` or `\r\n\r\n`), so a name split across
    /// network chunks is still found. Bytes are released as soon as their
    /// event is complete.
    pub(crate) struct RenameEvents<S> {
        #[pin]
        inner: S,
        rename: ModelRename,
        pending: BytesMut,
        // The current event outgrew `MAX_EVENT`: pass bytes through
        // until its end.
        passthrough: bool,
    }
}

impl<S> RenameEvents<S> {
    pub(crate) fn new(inner: S, rename: ModelRename) -> Self {
        Self {
            inner,
            rename,
            pending: BytesMut::new(),
            passthrough: false,
        }
    }
}

/// End of the first complete event in `buf`: just past its blank line.
fn event_end(buf: &[u8]) -> Option<usize> {
    let lf = memchr::memmem::find(buf, b"\n\n").map(|i| i + 2);
    let crlf = memchr::memmem::find(buf, b"\r\n\r\n").map(|i| i + 4);
    match (lf, crlf) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

impl<S, E> Stream for RenameEvents<S>
where
    S: Stream<Item = Result<Bytes, E>>,
{
    type Item = Result<Bytes, E>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let mut this = self.project();
        loop {
            match this.inner.as_mut().poll_next(cx) {
                Poll::Ready(Some(Ok(chunk))) => {
                    this.pending.extend_from_slice(&chunk);
                    let mut out = BytesMut::new();
                    while let Some(end) = event_end(this.pending) {
                        let event = this.pending.split_to(end);
                        if std::mem::take(this.passthrough) {
                            out.extend_from_slice(&event);
                        } else {
                            match this.rename.apply(&event) {
                                Some(renamed) => out.extend_from_slice(&renamed),
                                None => out.extend_from_slice(&event),
                            }
                        }
                    }
                    if *this.passthrough || this.pending.len() > MAX_EVENT {
                        *this.passthrough = true;
                        // Keep a possible partial blank line (up to
                        // `\r\n\r` before the final `\n`) so the event's
                        // end is still found when it spans two chunks.
                        let flush = this.pending.len().saturating_sub(3);
                        out.extend_from_slice(&this.pending.split_to(flush));
                    }
                    if out.is_empty() {
                        // Mid-event: wait for more bytes.
                        continue;
                    }
                    return Poll::Ready(Some(Ok(out.freeze())));
                }
                Poll::Ready(Some(Err(e))) => return Poll::Ready(Some(Err(e))),
                Poll::Ready(None) => {
                    // A final event without a trailing blank line.
                    if this.pending.is_empty() {
                        return Poll::Ready(None);
                    }
                    let rest = this.pending.split();
                    let out = match (*this.passthrough, this.rename.apply(&rest)) {
                        (false, Some(renamed)) => Bytes::from(renamed),
                        _ => rest.freeze(),
                    };
                    return Poll::Ready(Some(Ok(out)));
                }
                Poll::Pending => return Poll::Pending,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use futures::StreamExt;

    use super::*;

    fn r() -> ModelRename {
        ModelRename::new("real-2024", "alias").unwrap()
    }

    fn apply(s: &str) -> String {
        r().apply(s.as_bytes())
            .map_or_else(|| s.to_owned(), |v| String::from_utf8(v).unwrap())
    }

    #[test]
    fn same_name_needs_nothing() {
        assert!(ModelRename::new("m", "m").is_none());
    }

    #[test]
    fn replaces_model_fields_only() {
        assert_eq!(
            apply(r#"{"model":"real-2024","x":1}"#),
            r#"{"model":"alias","x":1}"#
        );
        assert_eq!(
            apply(r#"{"model" : "real-2024"}"#),
            r#"{"model" : "alias"}"#
        );
        assert_eq!(
            apply(r#"{"response":{"model":"real-2024"}}"#),
            r#"{"response":{"model":"alias"}}"#,
            "nested, e.g. Responses events and Anthropic message_start"
        );
        assert_eq!(
            apply(r#"{"modelVersion":"real-2024"}"#),
            r#"{"modelVersion":"alias"}"#
        );
        // Content that merely mentions the name is not touched.
        let text = r#"{"model":"other","content":"I am real-2024","note":"real-2024"}"#;
        assert_eq!(apply(text), text);
        // Nor a different model the upstream reports.
        let other = r#"{"model":"real-2024-snapshot"}"#;
        assert_eq!(apply(other), other);
        assert!(r().apply(b"{}").is_none(), "no match: original buffer kept");
    }

    #[test]
    fn names_are_compared_as_json_strings() {
        let r = ModelRename::new("a\"b", "c").unwrap();
        let out = r.apply(br#"{"model":"a\"b"}"#).unwrap();
        assert_eq!(out, br#"{"model":"c"}"#);
    }

    async fn run(chunks: &[&str]) -> String {
        let inner = futures::stream::iter(
            chunks
                .iter()
                .map(|c| Ok::<_, std::io::Error>(Bytes::from((*c).to_owned()))),
        );
        let out: Vec<Bytes> = RenameEvents::new(inner, r())
            .map(|c| c.unwrap())
            .collect()
            .await;
        String::from_utf8(out.concat()).unwrap()
    }

    #[tokio::test]
    async fn stream_rewrites_across_chunk_boundaries() {
        let out = run(&[
            "data: {\"model\":\"rea",
            "l-2024\",\"x\":1}\n",
            "\ndata: {\"model\":\"real-2024\"}\n\ndata: [DONE]\n\n",
        ])
        .await;
        assert_eq!(
            out,
            "data: {\"model\":\"alias\",\"x\":1}\n\ndata: {\"model\":\"alias\"}\n\ndata: [DONE]\n\n"
        );
    }

    #[tokio::test]
    async fn stream_keeps_framing() {
        let input = "event: message_start\r\ndata: {\"message\":{\"model\":\"real-2024\"}}\r\n\r\n: ping\r\n\r\n";
        assert_eq!(run(&[input]).await, input.replace("real-2024", "alias"));
        // A trailing event without a blank line is still rewritten.
        assert_eq!(
            run(&["data: {\"model\":\"real-2024\"}"]).await,
            "data: {\"model\":\"alias\"}"
        );
    }

    #[tokio::test]
    async fn oversized_events_pass_through() {
        // An event that grows past the cap before it ends is forwarded
        // as-is (memory stays bounded); the next event is rewritten again,
        // even when the blank line between them is split across chunks.
        let big = "x".repeat(MAX_EVENT + 10);
        let head = format!("data: {{\"d\":\"{big}");
        let out = run(&[
            &head,
            "\",\"model\":\"real-2024\"}\n",
            "\ndata: {\"model\":\"real-2024\"}\n\n",
        ])
        .await;
        assert!(out.starts_with(&head));
        assert!(
            out.ends_with("\"model\":\"real-2024\"}\n\ndata: {\"model\":\"alias\"}\n\n"),
            "{}",
            &out[out.len() - 80..]
        );
    }

    #[tokio::test]
    async fn complete_large_events_are_still_rewritten() {
        let big = "x".repeat(MAX_EVENT + 10);
        let input = format!("data: {{\"d\":\"{big}\",\"model\":\"real-2024\"}}\n\n");
        let out = run(&[&input]).await;
        assert!(out.ends_with("\"model\":\"alias\"}\n\n"));
    }
}
