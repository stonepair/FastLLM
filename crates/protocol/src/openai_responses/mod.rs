//! OpenAI Responses API wire format (`/v1/responses`).
//!
//! Unlike Chat Completions, conversations are lists of typed items
//! (messages, function calls, reasoning, hosted-tool calls) and may be held
//! server-side (`previous_response_id`, `conversation`).

mod item;
mod request;
mod response;

pub use item::*;
pub use request::*;
pub use response::*;
