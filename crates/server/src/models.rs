//! Model listing: `GET /v1/models` (OpenAI and Anthropic) and
//! `GET /v1beta/models` (Gemini), each in its vendor's response shape.
//!
//! Lists are scoped to the caller. The OpenAI list also includes models
//! available through the embeddings and rerank endpoints.
//!
//! OpenAI and Anthropic share the path; a request carrying `x-api-key` or
//! `anthropic-version` (both sent by every Anthropic SDK) gets Anthropic's
//! shape, anything else OpenAI's. The list is small and returned in one
//! page; pagination parameters are accepted and ignored.

use std::sync::Arc;

use axum::Json;
use axum::extract::{RawQuery, State};
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use fastllm_protocol::relay::Protocol;
use serde_json::{Value, json};

use crate::state::AppState;

/// Release time reported for every model. Vendors report when a model was
/// released; a gateway does not know, and these fields are required.
const EPOCH_UNIX: u64 = 0;
const EPOCH_RFC3339: &str = "1970-01-01T00:00:00Z";

/// `GET /v1/models`.
pub(crate) async fn list(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Response {
    let protocol = if headers.contains_key("x-api-key") || headers.contains_key("anthropic-version")
    {
        Protocol::Anthropic
    } else {
        Protocol::OpenAiChat
    };
    let caller = match st.authenticate(protocol, &headers).await {
        Ok(c) => c,
        Err(e) => return e.into_response_for(protocol),
    };
    let requested = query
        .as_deref()
        .unwrap_or_default()
        .split('&')
        .find_map(|part| part.strip_prefix("protocol="));
    let selected = match requested {
        Some(name) => match Protocol::from_name(name) {
            Some(selected)
                if selected == protocol
                    || protocol == Protocol::OpenAiChat
                        && (selected == Protocol::OpenAiResponses
                            || selected.is_non_conversation()) =>
            {
                Some(selected)
            }
            _ => {
                return crate::error::RelayError::BadRequest("invalid model list protocol".into())
                    .into_response_for(protocol);
            }
        },
        None => None,
    };
    let mut models = st.models(selected.unwrap_or(protocol), &caller);
    if selected.is_none() && protocol == Protocol::OpenAiChat {
        models.extend(st.models(Protocol::OpenAiEmbeddings, &caller));
        models.extend(st.models(Protocol::Rerank, &caller));
        models.sort_unstable();
        models.dedup();
    }
    let body = match protocol {
        Protocol::Anthropic => anthropic(&models),
        _ => openai(&models),
    };
    Json(body).into_response()
}

/// `GET /v1beta/models`.
pub(crate) async fn list_gemini(State(st): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let caller = match st.authenticate(Protocol::Gemini, &headers).await {
        Ok(c) => c,
        Err(e) => return e.into_response_for(Protocol::Gemini),
    };
    Json(gemini(&st.models(Protocol::Gemini, &caller))).into_response()
}

fn openai(models: &[String]) -> Value {
    let data: Vec<Value> = models
        .iter()
        .map(
            |m| json!({ "id": m, "object": "model", "created": EPOCH_UNIX, "owned_by": "fastllm" }),
        )
        .collect();
    json!({ "object": "list", "data": data })
}

fn anthropic(models: &[String]) -> Value {
    let data: Vec<Value> = models
        .iter()
        .map(|m| {
            json!({
                "type": "model",
                "id": m,
                "display_name": m,
                "created_at": EPOCH_RFC3339,
            })
        })
        .collect();
    json!({
        "data": data,
        "has_more": false,
        "first_id": models.first(),
        "last_id": models.last(),
    })
}

fn gemini(models: &[String]) -> Value {
    let data: Vec<Value> = models
        .iter()
        .map(|m| {
            json!({
                "name": format!("models/{m}"),
                "baseModelId": m,
                "displayName": m,
                "supportedGenerationMethods": ["generateContent", "streamGenerateContent"],
            })
        })
        .collect();
    json!({ "models": data })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shapes() {
        let m = vec!["a".to_owned(), "b".to_owned()];
        let o = openai(&m);
        assert_eq!(o["object"], "list");
        assert_eq!(o["data"][1]["id"], "b");
        assert_eq!(o["data"][0]["object"], "model");

        let a = anthropic(&m);
        assert_eq!(a["data"][0]["type"], "model");
        assert_eq!(a["first_id"], "a");
        assert_eq!(a["last_id"], "b");
        assert_eq!(a["has_more"], false);
        assert!(anthropic(&[])["first_id"].is_null());

        let g = gemini(&m);
        assert_eq!(g["models"][0]["name"], "models/a");
    }
}
