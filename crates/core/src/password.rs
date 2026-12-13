//! Member passwords: hashed with argon2id, never stored as given.
//!
//! The stored form is a PHC string (`$argon2id$v=19$m=...$salt$hash`),
//! which carries its own parameters, so stronger parameters later still
//! verify old hashes. Verification takes the same time whether or not the
//! member exists (see [`verify_or_dummy`]), so a login form cannot tell
//! usernames apart by timing.

use argon2::Argon2;
use argon2::password_hash::{PasswordHasher, PasswordVerifier, phc::PasswordHash};

/// Shortest password accepted.
pub const MIN_LEN: usize = 8;
/// Longest password accepted: argon2 hashes any length, but a megabyte
/// password is a way to burn CPU, not a password.
pub const MAX_LEN: usize = 256;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PasswordError {
    #[error("password must be {MIN_LEN} to {MAX_LEN} characters")]
    Length,
    #[error("hashing the password failed")]
    Hash,
}

/// Checks a new password's shape.
///
/// # Errors
/// When it is too short or too long.
pub fn check(password: &str) -> Result<(), PasswordError> {
    let n = password.chars().count();
    if (MIN_LEN..=MAX_LEN).contains(&n) {
        Ok(())
    } else {
        Err(PasswordError::Length)
    }
}

/// The PHC string to store for `password`.
///
/// # Errors
/// When the password is out of bounds, or the RNG is unavailable.
pub fn hash(password: &str) -> Result<String, PasswordError> {
    check(password)?;
    Argon2::default()
        .hash_password(password.as_bytes())
        .map(|h| h.to_string())
        .map_err(|_| PasswordError::Hash)
}

/// Whether `password` matches the stored PHC string. A malformed stored
/// value never matches.
#[must_use]
pub fn verify(password: &str, stored: &str) -> bool {
    if password.chars().count() > MAX_LEN {
        return false;
    }
    PasswordHash::new(stored).is_ok_and(|h| {
        Argon2::default()
            .verify_password(password.as_bytes(), &h)
            .is_ok()
    })
}

/// Like [`verify`] when the member exists; otherwise spends the same time
/// on a fixed hash and returns false.
#[must_use]
pub fn verify_or_dummy(password: &str, stored: Option<&str>) -> bool {
    // A hash of a random string, made once with default parameters.
    const DUMMY: &str = "$argon2id$v=19$m=19456,t=2,p=1$c29tZXNhbHRzb21lc2FsdA$9xWQ1OBsnmPc0g0TNv0ubX/q/vxhbHKmBuLf1L0bN/4";
    match stored {
        Some(s) => verify(password, s),
        None => {
            let _ = verify(password, DUMMY);
            false
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn hashes_verify_and_differ_per_call() {
        let a = hash("correct horse").unwrap();
        let b = hash("correct horse").unwrap();
        assert!(a.starts_with("$argon2id$"));
        assert_ne!(a, b, "salted");
        assert!(verify("correct horse", &a));
        assert!(!verify("correct horsf", &a));
        assert!(!verify("x", "not a hash"));
        assert!(!verify_or_dummy("correct horse", None));
        assert!(verify_or_dummy("correct horse", Some(&a)));
    }

    #[test]
    fn lengths_are_bounded() {
        assert_eq!(hash("short"), Err(PasswordError::Length));
        assert_eq!(check(&"x".repeat(MAX_LEN + 1)), Err(PasswordError::Length));
        assert!(check("eight ch").is_ok());
    }
}
