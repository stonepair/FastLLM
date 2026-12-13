//! Wire-level types for the client-facing and upstream LLM APIs.
//!
//! This crate is pure data and computation: request/response types for the
//! OpenAI, Anthropic and Gemini formats, conversion between them, and SSE
//! framing. It has no runtime or network dependencies so it can be unit
//! tested and benchmarked in isolation.
//!
//! All wire types preserve unknown fields and unknown enum values; see
//! [`common`] for the conventions.

pub mod anthropic;
pub mod common;
pub mod convert;
pub mod gemini;
pub mod ir;
pub mod openai_chat;
pub mod openai_responses;
pub mod relay;
