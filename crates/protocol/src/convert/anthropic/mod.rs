//! Anthropic Messages ↔ IR.

mod request;
mod response;
mod stream;

pub use request::{decode_request, encode_request};
pub use response::{decode_response, encode_response};
pub use stream::{StreamDecoder, StreamEncoder};

use std::collections::HashMap;

use serde_json::{Map, Value};

use crate::anthropic as a;
use crate::common::Nullable;
use crate::convert::util::{anthropic_tool_id, check_tool_name, unwrap_reasoning, wrap_reasoning};
use crate::ir::{
    Arguments, Diagnostics, Effort, Event, FunctionTool, Media, Message, Opaque, OutputFormat,
    Part, Reasoning, Request, Response, Role, Sampling, StopReason, ToolCall, ToolChoice,
    ToolResult, Unconvertible, Vendor,
};
use crate::relay::{Protocol, SpeedTier, Usage};

const ME: Protocol = Protocol::Anthropic;
