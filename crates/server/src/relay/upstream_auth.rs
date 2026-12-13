//! Authenticating upstream requests: what [`fastllm_providers::upstream`]
//! decides, carried out (OAuth tokens fetched and cached, SigV4 signed).

use std::time::{Duration, Instant, SystemTime};

use fastllm_protocol::relay::Protocol;
use fastllm_providers::Provider;
use fastllm_providers::upstream::{Auth, Credential, ServiceAccount, parse_token_response};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};

use crate::error::{UpstreamError, UpstreamFailure};

/// A token is replaced this long before Google says it expires, so a
/// request never starts with one about to lapse.
pub(super) const REFRESH_MARGIN: Duration = Duration::from_secs(5 * 60);
pub(super) const TOKEN_TIMEOUT: Duration = Duration::from_secs(15);

/// A key's OAuth access token, when it has one. One per key: requests on
/// the key wait for a single fetch rather than each fetching their own.
#[derive(Debug, Default)]
pub(crate) struct TokenCache(tokio::sync::Mutex<Option<(String, Instant)>>);

impl TokenCache {
    async fn get(
        &self,
        client: &reqwest::Client,
        sa: &ServiceAccount,
        shared: Option<&super::oauth_cache::SharedOAuthTokens>,
    ) -> Result<String, UpstreamError> {
        let mut slot = self.0.lock().await;
        if let Some((token, until)) = slot.as_ref()
            && Instant::now() < *until
        {
            return Ok(token.clone());
        }
        let (token, lifetime) = if let Some(shared) = shared {
            let identity = format!("{}\0{}", sa.identity(), sa.token_uri());
            shared.get(&identity, fetch_token(client, sa)).await?
        } else {
            let (token, duration) = fetch_token(client, sa).await?;
            (token, duration.saturating_sub(REFRESH_MARGIN))
        };
        *slot = Some((token.clone(), Instant::now() + lifetime));
        Ok(token)
    }
}

async fn fetch_token(
    client: &reqwest::Client,
    sa: &ServiceAccount,
) -> Result<(String, Duration), UpstreamError> {
    let auth = |e: String| UpstreamError::new(UpstreamFailure::Auth, e);
    let form = sa
        .token_request(SystemTime::now())
        .map_err(|e| auth(e.to_string()))?;
    // Not reaching Google is transient; Google refusing the account is not.
    let resp = client
        .post(sa.token_uri())
        .header(
            reqwest::header::CONTENT_TYPE,
            "application/x-www-form-urlencoded",
        )
        .body(form)
        .timeout(TOKEN_TIMEOUT)
        .send()
        .await
        .map_err(UpstreamError::transport)?;
    let body = resp.bytes().await.map_err(UpstreamError::transport)?;
    parse_token_response(&body).map_err(|e| auth(e.to_string()))
}

/// What an upstream request needs to authenticate.
pub(crate) struct Target<'a> {
    pub(crate) client: &'a reqwest::Client,
    pub(crate) provider: Provider,
    pub(crate) base_url: &'a str,
    pub(crate) protocol: Protocol,
    pub(crate) cred: &'a Credential,
    pub(crate) tokens: &'a TokenCache,
    pub(crate) shared_tokens: Option<&'a super::oauth_cache::SharedOAuthTokens>,
}

impl Target<'_> {
    /// Adds the authentication of a `method` request to `url` with `body`
    /// to `headers`. Headers already there (forwarded from the client) are
    /// replaced, except `anthropic-version`: a client's choice of version
    /// stands. A SigV4 signature covers `content-type`, which is set here.
    pub(crate) async fn authorize(
        &self,
        method: &str,
        url: &str,
        body: &[u8],
        headers: &mut HeaderMap,
    ) -> Result<(), UpstreamError> {
        let setup = |e: fastllm_providers::upstream::SetupError| {
            UpstreamError::new(UpstreamFailure::Auth, e)
        };
        match self
            .provider
            .auth(self.base_url, self.protocol, self.cred)
            .map_err(setup)?
        {
            Auth::Headers(pairs) => {
                for (name, value) in pairs {
                    if name == "anthropic-version" && headers.contains_key(name) {
                        continue;
                    }
                    put(headers, name, &value);
                }
            }
            Auth::GoogleToken(sa) => {
                let token = self.tokens.get(self.client, sa, self.shared_tokens).await?;
                put(headers, "authorization", &format!("Bearer {token}"));
            }
            Auth::SigV4 {
                key,
                service,
                region,
            } => {
                if self.protocol == Protocol::Anthropic
                    && !headers.contains_key("anthropic-version")
                {
                    headers.insert("anthropic-version", HeaderValue::from_static("2023-06-01"));
                }
                headers.insert(
                    reqwest::header::CONTENT_TYPE,
                    HeaderValue::from_static("application/json"),
                );
                // Nothing else may claim to be the credential.
                headers.remove(reqwest::header::AUTHORIZATION);
                headers.remove("x-api-key");
                let signed = fastllm_providers::upstream::sign_aws(
                    key,
                    service,
                    &region,
                    method,
                    url,
                    body,
                    SystemTime::now(),
                )
                .map_err(setup)?;
                for (name, value) in signed {
                    if let Ok(n) = HeaderName::from_bytes(name.as_bytes()) {
                        put_named(headers, n, &value);
                    }
                }
            }
        }
        Ok(())
    }
}

fn put(headers: &mut HeaderMap, name: &'static str, value: &str) {
    put_named(headers, HeaderName::from_static(name), value);
}

fn put_named(headers: &mut HeaderMap, name: HeaderName, value: &str) {
    if let Ok(mut v) = HeaderValue::from_str(value) {
        v.set_sensitive(true);
        headers.insert(name, v);
    }
}

/// What asking for a model listing found.
pub(crate) enum Checked {
    /// The upstream's model listing answered.
    Listed { status: u16, body: String },
    /// No listing to ask, but the credential was exchanged for a token:
    /// the account and its key are valid.
    Credentials,
    /// No listing, and a static key: nothing can be checked without
    /// spending tokens.
    Nothing,
}

/// Lists the upstream's models with a key, or, where there is no
/// listing, at least obtains a token for it. Spends no tokens; for
/// filling in an upstream's models, not for telling whether it works (see
/// [`crate::relay::model_test`]).
pub(crate) async fn check_key(t: Target<'_>, timeout: Duration) -> Result<Checked, UpstreamError> {
    let Some(url) = t.provider.models_url(t.base_url, t.protocol) else {
        return match t.cred {
            Credential::Google(sa) => {
                t.tokens.get(t.client, sa, t.shared_tokens).await?;
                Ok(Checked::Credentials)
            }
            _ => Ok(Checked::Nothing),
        };
    };
    let mut headers = HeaderMap::new();
    t.authorize("GET", &url, b"", &mut headers).await?;
    let resp = t
        .client
        .get(url)
        .headers(headers)
        .timeout(timeout)
        .send()
        .await
        .map_err(UpstreamError::transport)?;
    let status = resp.status().as_u16();
    let body = resp.text().await.unwrap_or_default();
    Ok(Checked::Listed { status, body })
}

/// What a failed attempt means for its key. A key the gateway cannot
/// authenticate with is set aside like one the upstream rejected.
pub(crate) fn verdict_of(e: &UpstreamError) -> fastllm_core::schedule::Verdict {
    match e.kind {
        UpstreamFailure::Auth | UpstreamFailure::Config => fastllm_core::schedule::Verdict {
            retry: true,
            penalty: Some(fastllm_core::health::Penalty::Rejected),
        },
        k => fastllm_core::schedule::of_failure(k.is_retryable()),
    }
}
