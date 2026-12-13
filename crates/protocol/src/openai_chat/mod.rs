//! OpenAI Chat Completions wire format (`/v1/chat/completions`).
//!
//! Also the de-facto format of most "OpenAI-compatible" upstreams (DeepSeek,
//! Qwen, vLLM, Ollama, OpenRouter, …), so non-standard but widespread fields
//! such as `reasoning_content` are modelled explicitly.

mod request;
mod response;

pub use request::*;
pub use response::*;
