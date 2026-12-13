//! Random suggestions for new logins and account names, drawn from
//! alphabets without lookalike characters.

use crate::error::StoreError;

/// A first password: 16 characters from an alphabet without lookalikes
/// (no 0/O, 1/l/I), so it can be read out and typed without mistakes.
/// About 93 bits.
///
/// # Errors
/// Fails when the system has no randomness.
pub fn suggest_password() -> Result<String, StoreError> {
    random_from(
        b"ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz23456789",
        16,
    )
}

/// A short code for naming a new account: 4 uppercase letters or digits,
/// without lookalikes. Callers put it after a word in the reader's
/// language and check the whole name is free.
///
/// # Errors
/// Fails when the system has no randomness.
pub fn suggest_code() -> Result<String, StoreError> {
    random_from(b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789", 4)
}

/// `len` characters drawn uniformly from `alphabet` (at most 256).
pub(super) fn random_from(alphabet: &[u8], len: usize) -> Result<String, StoreError> {
    // Rejection sampling: bytes at or above the largest multiple of the
    // alphabet's size are skipped, so every character is equally likely.
    let n = alphabet.len();
    let cut = 256 - 256 % n;
    let mut out = String::with_capacity(len);
    let mut buf = [0u8; 64];
    while out.len() < len {
        getrandom::fill(&mut buf).map_err(|_| StoreError::Rng)?;
        for b in buf.iter().map(|b| usize::from(*b)).filter(|b| *b < cut) {
            if out.len() == len {
                break;
            }
            out.push(char::from(alphabet[b % n]));
        }
    }
    Ok(out)
}
