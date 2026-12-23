//! Same protocol on both sides: the request body is forwarded with at most
//! a couple of top-level fields rewritten, and the response streams back
//! byte for byte while usage is read on the side.

use axum::body::Body;
use axum::http::StatusCode;
use axum::response::Response;
use bytes::Bytes;
use fastllm_protocol::relay::{
    Protocol, RequestView, response_usage, rewrite_top_level, stream_options_with_usage,
};
use futures::TryStreamExt;
use serde_json::value::{RawValue, to_raw_value};

use super::log::RequestLog;
use super::minimax_search;
use super::model_name::{ModelRename, RenameEvents};
use super::moonshot_search;
use super::sse::{StreamEnd, StreamSettlement, UsageTap, wait_for_finalization};
use super::{Incoming, forward_response_headers, is_sse};
use crate::error::RelayError;
use crate::state::Upstream;

/// Same protocol on both sides: forward the original bytes, rewriting at
/// most `model` and `stream_options` in the request and, for a mapped
/// model, the model name in the response (see [`crate::relay::model_name`]).
pub(super) fn passthrough_body(
    req: &Incoming<'_>,
    upstream: &Upstream,
) -> Result<Bytes, RelayError> {
    let upstream_model = upstream.upstream_model(&req.model);
    let view = RequestView::parse(&req.body).map_err(|e| RelayError::BadRequest(e.to_string()))?;
    let mut replace: Vec<(&str, Box<RawValue>)> = Vec::new();
    if !req.model_in_path && upstream_model != req.model {
        replace.push((
            "model",
            to_raw_value(upstream_model).map_err(RelayError::internal)?,
        ));
    }
    if req.protocol == Protocol::OpenAiChat && req.stream {
        let opts = stream_options_with_usage(view.stream_options)
            .map_err(|e| RelayError::BadRequest(format!("invalid `stream_options`: {e}")))?;
        replace.push(("stream_options", opts));
    }
    if req.protocol == Protocol::Anthropic
        && upstream.moonshot_search(&req.model)
        && memchr::memmem::find(&req.body, moonshot_search::SEARCH_ID_PREFIX.as_bytes()).is_some()
    {
        let mut messages =
            serde_json::from_slice(&req.body).map_err(|e| RelayError::BadRequest(e.to_string()))?;
        if moonshot_search::replay_history(&mut messages) {
            replace.push((
                "messages",
                to_raw_value(&messages.messages).map_err(RelayError::internal)?,
            ));
        }
    }
    if replace.is_empty() {
        return Ok(req.body.clone());
    }
    let refs: Vec<(&str, &RawValue)> = replace.iter().map(|(k, v)| (*k, &**v)).collect();
    Ok(Bytes::from(
        rewrite_top_level(&req.body, &refs).map_err(|e| RelayError::BadRequest(e.to_string()))?,
    ))
}

pub(super) async fn passthrough_response(
    req: &Incoming<'_>,
    upstream: &Upstream,
    answer: reqwest::Response,
    mut log: RequestLog,
) -> Result<Response, RelayError> {
    let protocol = req.protocol;
    let minimax_search = upstream
        .official_conversation()
        .is_some_and(|site| site.minimax_messages(protocol));
    let upstream_model = upstream.upstream_model(&req.model);
    let status = StatusCode::from_u16(answer.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
    let response_headers = forward_response_headers(answer.headers());
    log.status = status.as_u16();

    // Mapped model: answer under the name the client asked for.
    let rename = if status.is_success() {
        ModelRename::new(upstream_model, &req.model)
    } else {
        None
    };
    if status.is_success() && protocol.is_non_conversation() && is_sse(answer.headers()) {
        let error = crate::error::UpstreamError::new(
            crate::error::UpstreamFailure::InvalidResponse,
            "expected a JSON response from the upstream",
        );
        log.failed(req, StatusCode::BAD_GATEWAY.as_u16()).await;
        return Err(error.into());
    }
    let body = if status.is_success() && is_sse(answer.headers()) {
        let settlement = StreamSettlement::new(&log);
        let on_finish = settlement.clone();
        let tap = UsageTap::new(
            answer.bytes_stream().map_err(std::io::Error::other),
            protocol,
            Box::new(move |usage, end, bytes| {
                log.response_bytes = bytes;
                on_finish.record(log.finish(usage, end));
            }),
        )
        .minimax_search_meter(minimax_search)
        .finish_at_terminal(settlement.is_enabled() || req.claude_safeguards);
        match rename {
            Some(r) => settlement.body(RenameEvents::new(tap, r)),
            None => settlement.body(tap),
        }
    } else {
        // Non-streaming bodies (and all errors) are small: read them whole
        // so usage can be extracted, then forward them unchanged apart from
        // the model name of a mapped model.
        let (mut log, bytes) = log.read_body(req, answer).await?;
        let mut usage = if status.is_success() {
            response_usage(protocol, &bytes).unwrap_or_default()
        } else {
            Default::default()
        };
        if status.is_success() && minimax_search {
            usage = minimax_search::response_usage(&bytes, usage);
        }
        log.response_bytes = bytes.len() as u64;
        wait_for_finalization(log.finish(usage, StreamEnd::Complete)).await?;
        match rename.as_ref().and_then(|r| r.apply(&bytes)) {
            Some(renamed) => Body::from(renamed),
            None => Body::from(bytes),
        }
    };

    let mut response = Response::new(body);
    *response.status_mut() = status;
    *response.headers_mut() = response_headers;
    Ok(response)
}
