//! OpenAI Chat Completions ↔ IR.

mod request;
mod response;
mod stream;

pub use request::{decode_request, encode_request};
pub use response::{decode_response, encode_response};
pub use stream::{StreamDecoder, StreamEncoder};

use std::collections::HashMap;

use serde_json::Map;

use crate::common::Nullable;
use crate::convert::util::{check_tool_name, data_url, openai_tool_id};
use crate::ir::{
    Arguments, Diagnostics, Effort, Event, FunctionTool, Media, Message, Opaque, OutputFormat,
    Part, Reasoning, Request, Response, Role, Sampling, StopReason, ToolCall, ToolChoice,
    ToolResult, Unconvertible, Vendor,
};
use crate::openai_chat as o;
use crate::relay::{Protocol, ServiceTier, SpeedTier, Usage};

const ME: Protocol = Protocol::OpenAiChat;
