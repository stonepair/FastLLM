//! Bearer secrets the gateway issues (API keys, personal access
//! tokens, invite codes): how they are generated, shown and looked up.

use sha2::{Digest, Sha256};

use crate::error::StoreError;

/// Random characters after the prefix. 48 base62 characters carry about
/// 285 bits of entropy.
pub(crate) const RANDOM_LEN: usize = 48;

const BASE62: &[u8; 62] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";

/// Digest under which a secret (an API key, an access token) is stored and
/// looked up.
pub type SecretHash = [u8; 32];

/// The digest a presented secret is looked up by. Anything not shaped like
/// one of ours hashes to a value no stored secret has.
#[must_use]
pub fn hash(secret: &str) -> SecretHash {
    Sha256::digest(secret.as_bytes()).into()
}

/// A fresh secret: `prefix` and [`RANDOM_LEN`] uniform base62 characters.
pub(crate) fn generate_with(prefix: &str) -> Result<String, StoreError> {
    let mut out = String::with_capacity(prefix.len() + RANDOM_LEN);
    out.push_str(prefix);
    let mut buf = [0u8; 64];
    while out.len() < prefix.len() + RANDOM_LEN {
        getrandom::fill(&mut buf).map_err(|_| StoreError::Rng)?;
        // Rejection sampling: 248 = 4 * 62, so bytes below it map to
        // base62 without bias.
        for b in buf.iter().filter(|b| **b < 248) {
            if out.len() == prefix.len() + RANDOM_LEN {
                break;
            }
            out.push(char::from(BASE62[usize::from(*b % 62)]));
        }
    }
    Ok(out)
}

/// How a secret is shown once created: its prefix, the first three and
/// the last four random characters, `sk-fastllm-cEK...xAAA`, as vendors
/// show their keys. Seven of the 48 random characters leave 41 (over 240
/// bits) unknown.
pub(crate) fn hint_with(prefix: &str, secret: &str) -> String {
    let random = &secret[prefix.len().min(secret.len())..];
    let head: String = random.chars().take(3).collect();
    let tail: String = random
        .chars()
        .rev()
        .take(4)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    format!("{prefix}{head}...{tail}")
}
