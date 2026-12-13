//! Encryption of upstream credentials at rest.
//!
//! Secrets are sealed with AES-256-GCM under a master key that is supplied
//! by the operator (environment variable) and never written to the
//! database. The stored form is `nonce (12 B) || ciphertext || tag (16 B)`,
//! with a fresh random nonce per encryption.
//!
//! The owning upstream id is bound in as associated data, so a ciphertext
//! copied into another upstream's rows fails to decrypt instead of silently
//! authorising the wrong upstream.

use aes_gcm::aead::{Aead, Payload};
use aes_gcm::{Aes256Gcm, Key, KeyInit, Nonce};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;

const NONCE_LEN: usize = 12;

/// Master key for sealing and opening upstream secrets.
#[derive(Clone)]
pub struct SecretKey(Key<Aes256Gcm>);

impl std::fmt::Debug for SecretKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SecretKey(..)")
    }
}

/// Errors from [`SecretKey`].
#[derive(Debug, thiserror::Error)]
pub enum CryptoError {
    #[error("master key must be 32 bytes encoded as base64 (got {0} bytes)")]
    BadKeyLength(usize),
    #[error("master key is not valid base64")]
    BadKeyEncoding,
    #[error("secret could not be decrypted: wrong master key or corrupted data")]
    Decrypt,
    #[error("random number generator unavailable")]
    Rng,
}

impl SecretKey {
    /// Parses a base64-encoded 32-byte key.
    ///
    /// # Errors
    /// Fails when the input is not base64 or not exactly 32 bytes.
    pub fn from_base64(encoded: &str) -> Result<Self, CryptoError> {
        let bytes = STANDARD
            .decode(encoded.trim())
            .map_err(|_| CryptoError::BadKeyEncoding)?;
        let bytes: [u8; 32] = bytes
            .try_into()
            .map_err(|b: Vec<u8>| CryptoError::BadKeyLength(b.len()))?;
        Ok(Self(bytes.into()))
    }

    /// Generates a new random key and returns it with its base64 form.
    ///
    /// # Errors
    /// Fails when the operating system RNG is unavailable.
    pub fn generate() -> Result<(Self, String), CryptoError> {
        let mut bytes = [0u8; 32];
        getrandom::fill(&mut bytes).map_err(|_| CryptoError::Rng)?;
        let encoded = STANDARD.encode(bytes);
        Ok((Self(bytes.into()), encoded))
    }

    /// Encrypts `plaintext`, binding it to `context` (the owning upstream id).
    ///
    /// # Errors
    /// Fails when the operating system RNG is unavailable.
    pub fn seal(&self, plaintext: &str, context: i64) -> Result<Vec<u8>, CryptoError> {
        let mut nonce = [0u8; NONCE_LEN];
        getrandom::fill(&mut nonce).map_err(|_| CryptoError::Rng)?;
        let aad = context.to_le_bytes();
        let ciphertext = Aes256Gcm::new(&self.0)
            .encrypt(
                &Nonce::from(nonce),
                Payload {
                    msg: plaintext.as_bytes(),
                    aad: &aad,
                },
            )
            // Encryption only fails on absurd lengths (> 64 GiB).
            .map_err(|_| CryptoError::Decrypt)?;
        let mut out = Vec::with_capacity(NONCE_LEN + ciphertext.len());
        out.extend_from_slice(&nonce);
        out.extend_from_slice(&ciphertext);
        Ok(out)
    }

    /// Decrypts a value produced by [`seal`](Self::seal) with the same
    /// `context`.
    ///
    /// # Errors
    /// Fails on a wrong key, a wrong context, or tampered data.
    pub fn open(&self, sealed: &[u8], context: i64) -> Result<String, CryptoError> {
        if sealed.len() < NONCE_LEN {
            return Err(CryptoError::Decrypt);
        }
        let (nonce, ciphertext) = sealed.split_at(NONCE_LEN);
        let nonce: [u8; NONCE_LEN] = nonce.try_into().map_err(|_| CryptoError::Decrypt)?;
        let aad = context.to_le_bytes();
        let plaintext = Aes256Gcm::new(&self.0)
            .decrypt(
                &Nonce::from(nonce),
                Payload {
                    msg: ciphertext,
                    aad: &aad,
                },
            )
            .map_err(|_| CryptoError::Decrypt)?;
        String::from_utf8(plaintext).map_err(|_| CryptoError::Decrypt)
    }
}

impl SecretKey {
    /// Derives an independent 32-byte key for `purpose` (HMAC-SHA256 of the
    /// purpose under the master key, i.e. HKDF-Expand with one block; the
    /// master key is already uniformly random, so no extract step is
    /// needed). Different purposes give unrelated keys, and none of them
    /// reveals the master key.
    #[must_use]
    pub fn derive(&self, purpose: &[u8]) -> [u8; 32] {
        use hmac::{KeyInit as _, Mac as _};
        let mut mac = hmac::Hmac::<sha2::Sha256>::new_from_slice(self.0.as_slice())
            .unwrap_or_else(|_| unreachable!("HMAC accepts any key length"));
        mac.update(b"fastllm-derive:");
        mac.update(purpose);
        mac.finalize().into_bytes().into()
    }

    /// A key derived from this one for `purpose` (see [`derive`]), to seal
    /// with, so a leak of one purpose's ciphertexts says nothing of
    /// another's.
    ///
    /// [`derive`]: Self::derive
    #[must_use]
    pub fn derived(&self, purpose: &[u8]) -> Self {
        Self(self.derive(purpose).into())
    }
}

/// Display hint for a secret: its start and its last four characters,
/// `sk-proj-…a1B2`, as the start often names the kind of key (a project
/// key, an admin key, a vendor's prefix). The start shown grows with the
/// key, up to eight characters, and never more than a third of what is
/// left once the end is shown; a key under 12 characters shows only its
/// end. A service
/// account key file is shown by its account's email, and an AWS key
/// (`ACCESS_KEY_ID|SECRET…`) by its access key id: neither is secret, and
/// the end of the JSON or of a region says nothing.
pub(crate) fn hint(secret: &str) -> String {
    let secret = secret.trim();
    if secret.starts_with('{')
        && let Ok(v) = serde_json::from_str::<serde_json::Value>(secret)
        && let Some(email) = v.get("client_email").and_then(serde_json::Value::as_str)
    {
        return email.to_owned();
    }
    let shown = secret.split_once('|').map_or(secret, |(id, _)| id);
    let n = shown.chars().count();
    let head_len = if n < 12 { 0 } else { ((n - 4) / 3).min(8) };
    let head: String = shown.chars().take(head_len).collect();
    let tail: String = shown.chars().skip(n.saturating_sub(4)).collect();
    format!("{head}…{tail}")
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn derived_keys_depend_on_purpose_and_master() {
        let (k, _) = SecretKey::generate().unwrap();
        let (other, _) = SecretKey::generate().unwrap();
        assert_eq!(k.derive(b"a"), k.derive(b"a"));
        assert_ne!(k.derive(b"a"), k.derive(b"b"));
        assert_ne!(k.derive(b"a"), other.derive(b"a"));
    }

    #[test]
    fn round_trip() {
        let (key, encoded) = SecretKey::generate().unwrap();
        let sealed = key.seal("sk-upstream-123", 7).unwrap();
        assert!(
            !sealed.windows(6).any(|w| w == b"sk-ups"),
            "plaintext not visible"
        );
        assert_eq!(key.open(&sealed, 7).unwrap(), "sk-upstream-123");
        // The same key re-parsed from its encoding decrypts too.
        assert_eq!(
            SecretKey::from_base64(&encoded)
                .unwrap()
                .open(&sealed, 7)
                .unwrap(),
            "sk-upstream-123"
        );
    }

    #[test]
    fn nonce_is_fresh() {
        let (key, _) = SecretKey::generate().unwrap();
        assert_ne!(key.seal("x", 1).unwrap(), key.seal("x", 1).unwrap());
    }

    #[test]
    fn wrong_context_or_key_fails() {
        let (key, _) = SecretKey::generate().unwrap();
        let (other, _) = SecretKey::generate().unwrap();
        let sealed = key.seal("secret", 1).unwrap();
        assert!(
            key.open(&sealed, 2).is_err(),
            "ciphertext moved to another row"
        );
        assert!(other.open(&sealed, 1).is_err(), "different master key");
        let mut tampered = sealed.clone();
        *tampered.last_mut().unwrap() ^= 1;
        assert!(key.open(&tampered, 1).is_err());
    }

    #[test]
    fn key_parsing() {
        assert!(matches!(
            SecretKey::from_base64("not base64!"),
            Err(CryptoError::BadKeyEncoding)
        ));
        assert!(matches!(
            SecretKey::from_base64(&STANDARD.encode([0u8; 16])),
            Err(CryptoError::BadKeyLength(16))
        ));
        assert!(
            format!("{:?}", SecretKey::generate().unwrap().0).contains(".."),
            "debug output hides the key"
        );
    }

    #[test]
    fn hints() {
        assert_eq!(
            hint("sk-proj-AbCdEfGhIjKlMnOpQrStUvWxYz0123456789"),
            "sk-proj-…6789"
        );
        assert_eq!(
            hint("sk-ant-api03-abcdefghijklmnopqrstuvwxyz"),
            "sk-ant-a…wxyz"
        );
        assert_eq!(hint("sk-abcdef1234"), "sk-…1234");
        assert_eq!(hint("sk-1234"), "…1234");
        assert_eq!(hint("ab"), "…ab");
        assert_eq!(hint("AKIAEXAMPLE7890|secret|us-east-1"), "AKI…7890");
        assert_eq!(
            hint(r#"{"type":"service_account","client_email":"gw@p.iam.gserviceaccount.com"}"#),
            "gw@p.iam.gserviceaccount.com"
        );
    }
}
