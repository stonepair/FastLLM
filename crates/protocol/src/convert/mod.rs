//! Cross-format conversion through the [IR](crate::ir).
//!
//! Each protocol module converts requests, responses and stream events to
//! and from the IR. A request in protocol A for an upstream speaking B goes
//! `A -> IR -> B`; the response comes back `B -> IR -> A`.
//!
//! Covered: Anthropic Messages, OpenAI Chat Completions, OpenAI Responses
//! and Gemini `generateContent`, in every direction.

pub mod anthropic;
mod dropped;
pub mod gemini;
pub mod openai_chat;
pub mod openai_responses;
mod util;
