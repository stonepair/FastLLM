//! Anthropic Messages API wire format (`/v1/messages`).
//!
//! Checked against the OpenAPI spec bundled with the official Python SDK
//! (`cargo xtask check-specs`; see `reference/official/MANIFEST.txt`).

mod request;
mod response;

pub use request::*;
pub use response::*;
