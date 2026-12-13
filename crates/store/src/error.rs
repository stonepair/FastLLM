//! Errors shared by every store in this crate.

use crate::crypto::CryptoError;

/// Errors from [`Store`](crate::Store) and the stores it hands out.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    #[error("ClickHouse request log storage: {0}")]
    ClickHouse(String),
    #[error("database revision query timed out")]
    RevisionQueryTimedOut,
    #[error("request log delivery capacity is exhausted")]
    RequestLogCapacity,
    #[error(transparent)]
    Migrate(#[from] sqlx::migrate::MigrateError),
    #[error("this redemption code is invalid, expired, or unavailable")]
    InvalidRedeemCode,
    #[error("checkout does not match the payment order")]
    PaymentOrderMismatch,
    #[error("this top-up package has changed or is unavailable")]
    TopUpPackageChanged,
    #[error("upstream {upstream}: {source}")]
    Secret {
        upstream: String,
        source: CryptoError,
    },
    #[error("unknown protocol `{0}` in database")]
    Protocol(String),
    #[error("unknown provider `{0}` in database")]
    Provider(String),
    /// What was not found, e.g. "upstream `openai`" or "API key 7".
    #[error("{0} not found")]
    NotFound(String),
    /// Bad input; the message says what and why.
    #[error("{0}")]
    Invalid(String),
    /// The console already has its first administrator.
    #[error("the console is already set up; sign in instead")]
    AlreadySetUp,
    #[error("random number generator unavailable")]
    Rng,
}

impl StoreError {
    #[must_use]
    pub fn is_pool_unavailable(&self) -> bool {
        matches!(
            self,
            Self::Database(sqlx::Error::PoolTimedOut | sqlx::Error::PoolClosed)
                | Self::RevisionQueryTimedOut
        )
    }
}
