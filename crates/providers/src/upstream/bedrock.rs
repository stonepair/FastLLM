//! AWS Bedrock: reading its endpoints and signing requests with SigV4.

use std::time::SystemTime;

use super::{AwsKey, SetupError, host_of, strip_suffixes};

/// Signs a request with SigV4. Returns the headers to add (`x-amz-date`,
/// `authorization`, `x-amz-content-sha256` where needed). Signs `host`,
/// `content-type: application/json` and the body; headers added
/// afterwards are sent unsigned, which SigV4 allows.
///
/// # Errors
/// Fails when the URL cannot be parsed for signing.
pub fn sign_aws(
    key: &AwsKey,
    service: &str,
    region: &str,
    method: &str,
    url: &str,
    body: &[u8],
    now: SystemTime,
) -> Result<Vec<(String, String)>, SetupError> {
    use aws_sigv4::http_request::{SignableBody, SignableRequest, SigningSettings, sign};
    let identity = aws_credential_types::Credentials::new(
        &key.access_key_id,
        &key.secret_access_key,
        None,
        None,
        "fastllm",
    )
    .into();
    let params = aws_sigv4::sign::v4::SigningParams::builder()
        .identity(&identity)
        .region(region)
        .name(service)
        .time(now)
        .settings(SigningSettings::default())
        .build()
        .map_err(|e| SetupError::new(e.to_string()))?
        .into();
    let headers = [("content-type", "application/json")];
    let req = SignableRequest::new(method, url, headers.into_iter(), SignableBody::Bytes(body))
        .map_err(|e| SetupError::new(format!("cannot sign `{url}`: {e}")))?;
    let (instructions, _) = sign(req, &params)
        .map_err(|e| SetupError::new(format!("signing failed: {e}")))?
        .into_parts();
    Ok(instructions
        .headers()
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect())
}

/// A Bedrock endpoint, read from its base URL.
pub(super) struct BedrockEndpoint {
    /// The host part, without any API path.
    pub(super) root: String,
    /// Where the OpenAI-compatible paths start (`…/openai/v1` on
    /// `bedrock-runtime`, `…/v1` on `bedrock-mantle`).
    pub(super) openai: String,
    /// SigV4 signing name.
    pub(super) service: &'static str,
    /// From the host name: the label after `bedrock-runtime` /
    /// `bedrock-mantle`, which also covers VPC endpoint names.
    pub(super) region: Option<String>,
}

pub(super) fn bedrock(base: &str) -> Result<BedrockEndpoint, SetupError> {
    let host = host_of(base);
    let labels: Vec<&str> = host.split('.').collect();
    let at = labels
        .iter()
        .position(|l| *l == "bedrock-runtime" || *l == "bedrock-mantle");
    let service = match at.map(|i| labels[i]) {
        Some("bedrock-mantle") => "bedrock-mantle",
        _ => "bedrock",
    };
    let region = at
        .and_then(|i| labels.get(i + 1))
        .filter(|r| check_region(r).is_ok() && r.contains('-'))
        .map(|r| (*r).to_owned());
    let root = strip_suffixes(
        base,
        &[
            "/openai/v1",
            "/anthropic/v1",
            "/anthropic",
            "/openai",
            "/v1",
        ],
    );
    let openai = if base.ends_with("/openai/v1") || base.ends_with("/v1") {
        base.to_owned()
    } else if service == "bedrock-mantle" {
        format!("{root}/v1")
    } else {
        format!("{root}/openai/v1")
    };
    Ok(BedrockEndpoint {
        root: root.to_owned(),
        openai,
        service,
        region,
    })
}

pub(super) fn check_region(r: &str) -> Result<(), SetupError> {
    if !r.is_empty()
        && r.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        Ok(())
    } else {
        Err(SetupError::new(format!("`{r}` is not an AWS region")))
    }
}
#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::Provider;
    use std::time::Duration;

    use crate::upstream::Credential;

    #[test]
    fn sigv4_signs_host_date_and_body() {
        let Credential::Aws(k) = Provider::Bedrock
            .credential("AKIDEXAMPLE|wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY")
            .unwrap()
        else {
            panic!()
        };
        let t = SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000);
        let h = sign_aws(
            &k,
            "bedrock",
            "us-east-1",
            "POST",
            "https://bedrock-runtime.us-east-1.amazonaws.com/anthropic/v1/messages",
            b"{}",
            t,
        )
        .unwrap();
        let get = |n: &str| {
            h.iter()
                .find(|(k, _)| k == n)
                .map(|(_, v)| v.clone())
                .unwrap()
        };
        assert_eq!(get("x-amz-date"), "20270115T080000Z");
        let auth = get("authorization");
        assert!(
            auth.starts_with(
                "AWS4-HMAC-SHA256 Credential=AKIDEXAMPLE/20270115/us-east-1/bedrock/aws4_request"
            ),
            "{auth}"
        );
        assert!(
            auth.contains("SignedHeaders=content-type;host;x-amz-date"),
            "{auth}"
        );
        // The body is part of the signature.
        let other = sign_aws(
            &k,
            "bedrock",
            "us-east-1",
            "POST",
            "https://bedrock-runtime.us-east-1.amazonaws.com/anthropic/v1/messages",
            b"{\"a\":1}",
            t,
        )
        .unwrap();
        assert_ne!(other, h);
    }
}
