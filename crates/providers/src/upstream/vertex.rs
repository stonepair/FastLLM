//! Vertex AI: the project and location a base URL names, and the URL of
//! each protocol's endpoint under them.

use fastllm_protocol::relay::Protocol;

use super::{Credential, SetupError, host_of, path_of, unsupported};
use crate::Provider;

/// A Vertex endpoint: where the API starts, and the project and location
/// the base URL names, if any.
struct VertexEndpoint<'a> {
    root: &'a str,
    project: Option<&'a str>,
    location: Option<String>,
}

fn vertex(base: &str) -> VertexEndpoint<'_> {
    let path = path_of(base);
    let segs: Vec<&str> = path.split('/').collect();
    let after = |name: &str| {
        segs.iter()
            .position(|s| *s == name)
            .and_then(|i| segs.get(i + 1))
            .copied()
            .filter(|s| !s.is_empty())
    };
    let project = after("projects");
    let mut location = after("locations").map(str::to_owned);
    // The API root: the base up to its `/v1…` or `/projects` segment.
    let cut = ["/v1beta1", "/v1", "/projects"]
        .iter()
        .filter_map(|s| path.find(s))
        .min()
        .map_or(base.len(), |i| base.len() - path.len() + i);
    let root = &base[..cut];
    if location.is_none() {
        let host = host_of(base);
        location = if host == "aiplatform.googleapis.com" {
            Some("global".into())
        } else if let Some(l) = host.strip_suffix("-aiplatform.googleapis.com") {
            Some(l.to_owned())
        } else {
            host.strip_prefix("aiplatform.")
                .and_then(|h| h.strip_suffix(".rep.googleapis.com"))
                .map(str::to_owned)
        };
    }
    VertexEndpoint {
        root,
        project,
        location,
    }
}

pub(super) fn vertex_url(
    base: &str,
    protocol: Protocol,
    model: &str,
    stream: bool,
    cred: &Credential,
) -> Result<String, SetupError> {
    let ep = vertex(base);
    let project = ep.project.map(str::to_owned).or(match cred {
        Credential::Google(sa) => sa.project_id.clone(),
        _ => None,
    });
    let scope = match (&project, &ep.location) {
        (Some(p), Some(l)) => Some(format!("{}/v1/projects/{p}/locations/{l}", ep.root)),
        (Some(_), None) => {
            return Err(SetupError::new(
                "cannot tell the Vertex AI location from the base URL; use a regional endpoint \
                 such as https://us-east5-aiplatform.googleapis.com, or \
                 https://aiplatform.googleapis.com for the global one",
            ));
        }
        (None, _) => None,
    };
    let need_scope = || {
        scope.clone().ok_or_else(|| {
            SetupError::new(
                "no Google Cloud project: use a service account key file, or name it in the \
                 base URL (…/v1/projects/{project}/locations/{location})",
            )
        })
    };
    let method = |plain: &str, streaming: &str| {
        if stream {
            format!("{streaming}?alt=sse")
        } else {
            plain.to_owned()
        }
    };
    Ok(match protocol {
        Protocol::Gemini => {
            let m = method("generateContent", "streamGenerateContent");
            match &scope {
                Some(s) => format!("{s}/publishers/google/models/{model}:{m}"),
                // Express mode: an API key, no project.
                None => format!("{}/v1/publishers/google/models/{model}:{m}", ep.root),
            }
        }
        Protocol::Anthropic => format!(
            "{}/publishers/anthropic/models/{model}:{}",
            need_scope()?,
            method("rawPredict", "streamRawPredict")
        ),
        Protocol::OpenAiChat => format!("{}/endpoints/openapi/chat/completions", need_scope()?),
        _ => return Err(unsupported(Provider::Vertex, protocol)),
    })
}
#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::upstream::Auth;
    use crate::upstream::tests::key;

    #[test]
    fn vertex_urls() {
        let express = key("AQ.xyz");
        let url = |base, p, c: &Credential| Provider::Vertex.url(base, p, "gemini-x", false, c);
        // Express mode: no project in the URL.
        assert_eq!(
            url(
                "https://aiplatform.googleapis.com",
                Protocol::Gemini,
                &express
            )
            .unwrap(),
            "https://aiplatform.googleapis.com/v1/publishers/google/models/gemini-x:generateContent"
        );
        // Express mode serves Gemini only.
        assert!(
            Provider::Vertex
                .auth(
                    "https://aiplatform.googleapis.com",
                    Protocol::Anthropic,
                    &express
                )
                .is_err()
        );
        let Auth::Headers(h) = Provider::Vertex
            .auth(
                "https://aiplatform.googleapis.com",
                Protocol::Gemini,
                &express,
            )
            .unwrap()
        else {
            panic!()
        };
        assert_eq!(h, vec![("x-goog-api-key", "AQ.xyz".to_owned())]);
        // The base URL names project and location.
        let named = "https://us-east5-aiplatform.googleapis.com/v1/projects/p1/locations/us-east5";
        assert_eq!(
            Provider::Vertex
                .url(named, Protocol::Anthropic, "claude-x", true, &express)
                .unwrap(),
            "https://us-east5-aiplatform.googleapis.com/v1/projects/p1/locations/us-east5/publishers/anthropic/models/claude-x:streamRawPredict?alt=sse"
        );
        assert_eq!(
            url(named, Protocol::OpenAiChat, &express).unwrap(),
            "https://us-east5-aiplatform.googleapis.com/v1/projects/p1/locations/us-east5/endpoints/openapi/chat/completions"
        );
        assert!(
            url(
                "https://aiplatform.googleapis.com",
                Protocol::Anthropic,
                &express
            )
            .is_err()
        );
        assert!(url(named, Protocol::OpenAiResponses, &express).is_err());
        let ep = vertex("https://aiplatform.eu.rep.googleapis.com");
        assert_eq!(ep.location.as_deref(), Some("eu"));
    }
}
