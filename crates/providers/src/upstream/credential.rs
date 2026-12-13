//! Upstream keys: plain secrets, AWS access keys and Google service
//! accounts, parsed once when an upstream loads.

use std::time::{Duration, SystemTime};

use super::SetupError;

/// What a service account's token is for.
const GOOGLE_SCOPE: &str = "https://www.googleapis.com/auth/cloud-platform";
const GOOGLE_TOKEN_URI: &str = "https://oauth2.googleapis.com/token";

/// What one upstream key holds, parsed once when the upstream loads.
pub enum Credential {
    /// A secret sent as is, in the header the provider expects.
    Key(String),
    /// An AWS access key, for SigV4.
    Aws(AwsKey),
    /// A Google service account, exchanged for OAuth tokens.
    Google(Box<ServiceAccount>),
}

impl std::fmt::Debug for Credential {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Key(_) => f.write_str("Key(..)"),
            Self::Aws(k) => f
                .debug_struct("Aws")
                .field("access_key_id", &k.access_key_id)
                .field("region", &k.region)
                .finish_non_exhaustive(),
            Self::Google(sa) => f
                .debug_struct("Google")
                .field("client_email", &sa.client_email)
                .field("project_id", &sa.project_id)
                .finish_non_exhaustive(),
        }
    }
}

/// `ACCESS_KEY_ID|SECRET_ACCESS_KEY` or `ACCESS_KEY_ID|SECRET|REGION`
/// (the same form as new-api). Temporary credentials (a session token)
/// are not accepted: they expire within hours, and a gateway key must not.
pub struct AwsKey {
    pub(super) access_key_id: String,
    pub(super) secret_access_key: String,
    /// Overrides the region read from the endpoint's host name.
    pub(super) region: Option<String>,
}

/// A Google service account key file (the JSON downloaded from the
/// console). Its private key signs a JWT that Google's token endpoint
/// trades for an access token valid about an hour.
pub struct ServiceAccount {
    client_email: String,
    private_key_id: String,
    pub(super) project_id: Option<String>,
    token_uri: String,
    key: jsonwebtoken::EncodingKey,
}

impl std::fmt::Debug for ServiceAccount {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ServiceAccount")
            .field("client_email", &self.client_email)
            .field("project_id", &self.project_id)
            .finish_non_exhaustive()
    }
}

impl std::fmt::Debug for AwsKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AwsKey")
            .field("access_key_id", &self.access_key_id)
            .field("region", &self.region)
            .finish_non_exhaustive()
    }
}

impl ServiceAccount {
    /// Identifies the key, so a token is never reused after the key file
    /// is replaced.
    #[must_use]
    pub fn identity(&self) -> String {
        format!("{}\u{0}{}", self.client_email, self.private_key_id)
    }

    /// Where to trade the signed assertion ([`Self::token_request`]) for a token.
    #[must_use]
    pub fn token_uri(&self) -> &str {
        &self.token_uri
    }

    /// The form body of the token request: a JWT bearer grant signed with
    /// the account's key, valid one hour from `now`.
    ///
    /// # Errors
    /// Fails when the key cannot sign (it was checked when parsed).
    pub fn token_request(&self, now: SystemTime) -> Result<String, SetupError> {
        #[derive(serde::Serialize)]
        struct Claims<'a> {
            iss: &'a str,
            scope: &'a str,
            aud: &'a str,
            iat: u64,
            exp: u64,
        }
        let iat = now
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let mut header = jsonwebtoken::Header::new(jsonwebtoken::Algorithm::RS256);
        header.kid = Some(self.private_key_id.clone());
        let jwt = jsonwebtoken::encode(
            &header,
            &Claims {
                iss: &self.client_email,
                scope: GOOGLE_SCOPE,
                aud: &self.token_uri,
                iat,
                exp: iat + 3600,
            },
            &self.key,
        )
        .map_err(|e| SetupError::new(format!("signing the service account token request: {e}")))?;
        // The JWT is base64url and dots: nothing to escape.
        Ok(format!(
            "grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Ajwt-bearer&assertion={jwt}"
        ))
    }
}

/// Reads the token endpoint's answer: the access token and how long it
/// is valid.
///
/// # Errors
/// Fails when the answer has no `access_token`.
pub fn parse_token_response(body: &[u8]) -> Result<(String, Duration), SetupError> {
    #[derive(serde::Deserialize)]
    struct Answer {
        access_token: Option<String>,
        expires_in: Option<u64>,
        error: Option<String>,
        error_description: Option<String>,
    }
    let a: Answer = serde_json::from_slice(body)
        .map_err(|e| SetupError::new(format!("unreadable token response: {e}")))?;
    match a.access_token {
        Some(t) if !t.is_empty() => Ok((t, Duration::from_secs(a.expires_in.unwrap_or(3600)))),
        _ => Err(SetupError::new(format!(
            "Google refused the service account: {}",
            a.error_description
                .or(a.error)
                .unwrap_or_else(|| "no access token".into())
        ))),
    }
}

/// Splits pasted keys: whitespace or commas between plain keys, while a
/// JSON object (a service account key file, spaces and newlines included)
/// stays one key.
#[must_use]
pub fn split_keys(text: &str) -> Vec<String> {
    let mut keys = Vec::new();
    let mut plain = String::new();
    let flush = |plain: &mut String, keys: &mut Vec<String>| {
        keys.extend(
            plain
                .split(|c: char| c.is_whitespace() || c == ',')
                .filter(|k| !k.is_empty())
                .map(str::to_owned),
        );
        plain.clear();
    };
    let mut chars = text.char_indices().peekable();
    while let Some((start, c)) = chars.next() {
        if c != '{' {
            plain.push(c);
            continue;
        }
        flush(&mut plain, &mut keys);
        let (mut depth, mut in_str, mut esc, mut end) = (1u32, false, false, text.len());
        for (i, c) in chars.by_ref() {
            match (in_str, esc, c) {
                (true, true, _) => esc = false,
                (true, false, '\\') => esc = true,
                (true, false, '"') => in_str = false,
                (false, _, '"') => in_str = true,
                (false, _, '{') => depth += 1,
                (false, _, '}') => {
                    depth -= 1;
                    if depth == 0 {
                        end = i + 1;
                        break;
                    }
                }
                _ => {}
            }
        }
        keys.push(text[start..end].to_owned());
    }
    flush(&mut plain, &mut keys);
    keys
}

pub(super) fn service_account(json: &str) -> Result<ServiceAccount, SetupError> {
    #[derive(serde::Deserialize)]
    struct File {
        #[serde(rename = "type")]
        kind: Option<String>,
        client_email: Option<String>,
        private_key_id: Option<String>,
        private_key: Option<String>,
        project_id: Option<String>,
        token_uri: Option<String>,
    }
    let f: File = serde_json::from_str(json)
        .map_err(|e| SetupError::new(format!("the key is not a service account key file: {e}")))?;
    if f.kind.as_deref().is_some_and(|k| k != "service_account") {
        return Err(SetupError::new(
            "the key file is not a service account's (`type` must be `service_account`)",
        ));
    }
    let need = |v: Option<String>, name: &str| {
        v.filter(|s| !s.trim().is_empty())
            .ok_or_else(|| SetupError::new(format!("the service account key file has no `{name}`")))
    };
    let pem = need(f.private_key, "private_key")?;
    let key = jsonwebtoken::EncodingKey::from_rsa_pem(pem.as_bytes()).map_err(|e| {
        SetupError::new(format!(
            "the service account's private key is unreadable: {e}"
        ))
    })?;
    let token_uri = f
        .token_uri
        // The signed assertion is as good as a token: only send it over
        // TLS, or to this machine (tests, a local proxy).
        .filter(|u| {
            u.starts_with("https://")
                || u.starts_with("http://127.0.0.1:")
                || u.starts_with("http://localhost:")
        })
        .unwrap_or_else(|| GOOGLE_TOKEN_URI.into());
    Ok(ServiceAccount {
        client_email: need(f.client_email, "client_email")?,
        private_key_id: f.private_key_id.unwrap_or_default(),
        project_id: f.project_id.filter(|p| !p.trim().is_empty()),
        token_uri,
        key,
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use fastllm_protocol::relay::Protocol;

    use crate::Provider;
    use crate::upstream::Auth;

    const TEST_KEY: &str = include_str!("../../testdata/rsa.pem");

    fn sa_json(project: &str) -> String {
        serde_json::json!({
            "type": "service_account",
            "project_id": project,
            "private_key_id": "kid1",
            "private_key": TEST_KEY,
            "client_email": "gw@p1.iam.gserviceaccount.com",
            "token_uri": "https://oauth2.googleapis.com/token",
        })
        .to_string()
    }

    #[test]
    fn service_accounts_sign_token_requests() {
        let cred = Provider::Vertex.credential(&sa_json("p1")).unwrap();
        let base = "https://us-central1-aiplatform.googleapis.com";
        assert_eq!(
            Provider::Vertex
                .url(base, Protocol::Gemini, "gemini-x", true, &cred)
                .unwrap(),
            "https://us-central1-aiplatform.googleapis.com/v1/projects/p1/locations/us-central1/publishers/google/models/gemini-x:streamGenerateContent?alt=sse"
        );
        let Auth::GoogleToken(sa) = Provider::Vertex
            .auth(base, Protocol::Anthropic, &cred)
            .unwrap()
        else {
            panic!()
        };
        let form = sa.token_request(SystemTime::now()).unwrap();
        let jwt = form.split("assertion=").nth(1).unwrap();
        assert_eq!(jwt.split('.').count(), 3);
        let header: serde_json::Value =
            serde_json::from_slice(&b64(jwt.split('.').next().unwrap())).unwrap();
        assert_eq!(header["alg"], "RS256");
        assert_eq!(header["kid"], "kid1");
        let claims: serde_json::Value =
            serde_json::from_slice(&b64(jwt.split('.').nth(1).unwrap())).unwrap();
        assert_eq!(claims["iss"], "gw@p1.iam.gserviceaccount.com");
        assert_eq!(claims["aud"], "https://oauth2.googleapis.com/token");
        assert!(!format!("{cred:?}").contains("PRIVATE"));

        assert!(
            Provider::Vertex
                .credential(r#"{"type":"authorized_user"}"#)
                .is_err()
        );
        assert!(
            Provider::Vertex
                .credential(r#"{"type":"service_account","client_email":"a","private_key":"nope"}"#)
                .is_err()
        );
    }

    /// Decodes base64url without padding, for reading test JWTs.
    fn b64(s: &str) -> Vec<u8> {
        const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
        let mut out = Vec::new();
        let (mut buf, mut bits) = (0u32, 0);
        for c in s.bytes() {
            let v = A.iter().position(|&x| x == c).unwrap() as u32;
            buf = (buf << 6) | v;
            bits += 6;
            if bits >= 8 {
                bits -= 8;
                out.push((buf >> bits) as u8);
                buf &= (1 << bits) - 1;
            }
        }
        out
    }

    #[test]
    fn pasted_keys_keep_json_whole() {
        let text = "sk-a sk-b,sk-c\n{\n  \"type\": \"service_account\",\n  \"k\": \"a } b\"\n}\n{\"x\":{\"y\":1}} sk-d";
        assert_eq!(
            split_keys(text),
            [
                "sk-a",
                "sk-b",
                "sk-c",
                "{\n  \"type\": \"service_account\",\n  \"k\": \"a } b\"\n}",
                "{\"x\":{\"y\":1}}",
                "sk-d"
            ]
        );
    }

    #[test]
    fn token_responses() {
        let (t, d) = parse_token_response(
            br#"{"access_token":"ya29.x","expires_in":3599,"token_type":"Bearer"}"#,
        )
        .unwrap();
        assert_eq!((t.as_str(), d.as_secs()), ("ya29.x", 3599));
        let e = parse_token_response(
            br#"{"error":"invalid_grant","error_description":"Invalid JWT Signature."}"#,
        )
        .unwrap_err();
        assert!(e.to_string().contains("Invalid JWT Signature"));
    }
}
