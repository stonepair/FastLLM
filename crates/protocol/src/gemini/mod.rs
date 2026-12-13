//! Google Gemini API wire format (`models/{model}:generateContent`,
//! `:streamGenerateContent`, `:countTokens`).
//!
//! Checked against the official v1beta discovery document
//! (`cargo xtask check-specs`; see `reference/official/MANIFEST.txt`).

mod request;
mod response;

pub use request::*;
pub use response::*;
