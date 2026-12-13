//! Internal representation for cross-format conversion.
//!
//! Lives only in memory and is never serialized, so it is shaped by the
//! semantics the four protocols share rather than by any vendor's JSON.
//! Each protocol converts to and from this IR once; any pair of protocols
//! is bridged through a single hop.
//!
//! What cannot be represented portably is made explicit instead of being
//! dropped silently:
//! - opaque vendor data (thinking signatures, encrypted reasoning) is
//!   tagged with its origin in [`Opaque`] and only sent back to that vendor;
//! - everything else that is lost or adjusted is recorded in
//!   [`Diagnostics`].

use serde_json::Value;

use crate::relay::{Protocol, Usage};

// ---------------------------------------------------------------------------
// Request
// ---------------------------------------------------------------------------

/// A generation request.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Request {
    pub model: String,
    /// System instructions, in order. Mid-conversation system messages of
    /// the source are folded in here (with a diagnostic).
    pub system: Vec<String>,
    pub messages: Vec<Message>,
    pub tools: Vec<FunctionTool>,
    pub tool_choice: ToolChoice,
    pub parallel_tool_calls: Option<bool>,
    pub sampling: Sampling,
    pub max_output_tokens: Option<u32>,
    pub reasoning: Reasoning,
    pub output_format: OutputFormat,
    pub stream: bool,
    /// End-user identifier.
    pub user: Option<String>,
}

/// Sampling controls. Numbers keep their JSON form.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Sampling {
    pub temperature: Option<serde_json::Number>,
    pub top_p: Option<serde_json::Number>,
    pub top_k: Option<u32>,
    pub stop: Vec<String>,
}

/// Conversation turn author. System instructions are not a turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    User,
    Assistant,
}

/// One turn.
#[derive(Debug, Clone, PartialEq)]
pub struct Message {
    pub role: Role,
    pub content: Vec<Part>,
}

/// One piece of a turn.
#[derive(Debug, Clone, PartialEq)]
pub enum Part {
    Text(String),
    Image(Media),
    /// Document such as a PDF.
    File(Media),
    /// Assistant request to call a client tool.
    ToolCall(ToolCall),
    /// Client-supplied result of a tool call.
    ToolResult(ToolResult),
    /// Readable reasoning, optionally with the vendor's signature.
    Thinking {
        text: String,
        signature: Option<Opaque>,
    },
    /// Reasoning the vendor returned only in encrypted form.
    RedactedThinking(Opaque),
}

/// Image or document source.
#[derive(Debug, Clone, PartialEq)]
pub enum Media {
    Url(String),
    Base64 {
        media_type: String,
        data: String,
    },
    /// Vendor file-store id; only meaningful to that vendor.
    FileId(Opaque),
}

/// A tool call.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: Arguments,
}

/// A tool result.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolResult {
    pub call_id: String,
    /// Text and images only.
    pub content: Vec<Part>,
    pub is_error: bool,
}

/// Tool arguments. OpenAI sends JSON text (which may be malformed),
/// Anthropic and Gemini send JSON objects; the original form is kept and
/// converted only when the target needs the other one.
#[derive(Debug, Clone, PartialEq)]
pub enum Arguments {
    Json(Value),
    Text(String),
}

impl Arguments {
    /// JSON text, for targets that take a string.
    pub fn to_text(&self) -> String {
        match self {
            Self::Text(t) => t.clone(),
            Self::Json(v) => v.to_string(),
        }
    }

    /// JSON object, for targets that take an object. Text that is not a JSON
    /// object is wrapped as `{"_raw": text}` so it still reaches the model;
    /// returns whether that happened.
    pub fn to_object(&self) -> (Value, bool) {
        match self {
            Self::Json(v @ Value::Object(_)) => (v.clone(), false),
            Self::Json(v) => (serde_json::json!({ "_raw": v.to_string() }), true),
            Self::Text(t) if t.trim().is_empty() => (Value::Object(serde_json::Map::new()), false),
            Self::Text(t) => match serde_json::from_str::<Value>(t) {
                Ok(v @ Value::Object(_)) => (v, false),
                _ => (serde_json::json!({ "_raw": t }), true),
            },
        }
    }
}

/// Data only its originating vendor can interpret.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Opaque {
    pub vendor: Vendor,
    pub data: String,
}

/// Who issued an [`Opaque`] value. OpenAI Chat and Responses share the
/// vendor (and its file ids), so they are one value here.
///
/// A vendor is not a protocol: DeepSeek speaks the Anthropic protocol but
/// its thinking signatures mean nothing to Anthropic. Converters tag by
/// protocol; provider adapters retag what a compatible vendor issued.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Vendor {
    OpenAi,
    Anthropic,
    Google,
    DeepSeek,
}

impl Vendor {
    /// Stable lowercase name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::OpenAi => "openai",
            Self::Anthropic => "anthropic",
            Self::Google => "google",
            Self::DeepSeek => "deepseek",
        }
    }

    /// Parses [`as_str`](Self::as_str).
    pub fn from_name(name: &str) -> Option<Self> {
        [Self::OpenAi, Self::Anthropic, Self::Google, Self::DeepSeek]
            .into_iter()
            .find(|v| v.as_str() == name)
    }
}

impl From<Protocol> for Vendor {
    fn from(p: Protocol) -> Self {
        match p {
            Protocol::OpenAiChat
            | Protocol::OpenAiResponses
            | Protocol::OpenAiEmbeddings
            | Protocol::Rerank => Self::OpenAi,
            Protocol::Anthropic => Self::Anthropic,
            Protocol::Gemini => Self::Google,
        }
    }
}

/// Client tool definition.
#[derive(Debug, Clone, PartialEq)]
pub struct FunctionTool {
    pub name: String,
    pub description: Option<String>,
    /// JSON Schema of the arguments.
    pub parameters: Value,
}

/// Which tool, if any, the model must call.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum ToolChoice {
    #[default]
    Auto,
    None,
    /// Must call some tool.
    Required,
    /// Must call this tool.
    Named(String),
}

/// Reasoning configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Reasoning {
    /// Not specified: use the model's default.
    #[default]
    Default,
    Disabled,
    /// Effort level (OpenAI style).
    Effort(Effort),
    /// Token budget (Anthropic / Gemini style).
    Budget(u32),
}

/// Reasoning effort, coarsest common scale.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Effort {
    Low,
    Medium,
    High,
    Max,
}

impl Effort {
    /// Token budget for budget-style targets. Anthropic's minimum is 1024.
    /// `Max` has no fixed budget: 80% of the output limit, or `High`'s.
    pub fn to_budget(self, max_output: Option<u32>) -> u32 {
        match self {
            Self::Low => 1024,
            Self::Medium => 8192,
            Self::High => 24576,
            Self::Max => max_output.map_or(24576, |m| (m / 5 * 4).max(1024)),
        }
    }

    /// Effort level for effort-style targets.
    pub fn from_budget(budget: u32) -> Self {
        match budget {
            0..=1024 => Self::Low,
            1025..=8192 => Self::Medium,
            _ => Self::High,
        }
    }
}

/// Requested output format.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum OutputFormat {
    #[default]
    Text,
    /// Any JSON object.
    JsonObject,
    /// JSON matching a schema.
    JsonSchema {
        name: String,
        schema: Value,
        strict: Option<bool>,
    },
}

impl Request {
    /// Repairs tool-call pairing so every target accepts the history.
    ///
    /// Anthropic and OpenAI both reject a request in which a tool call is
    /// not answered by a result in the next turn, or a result has no call.
    /// Histories coming from another protocol violate this easily (a
    /// developer message between call and output, a dangling call at the
    /// end, a result for a call that was trimmed away). This:
    ///
    /// - drops tool calls that are never answered, and an assistant turn
    ///   left empty by that;
    /// - drops tool results whose call never appears;
    /// - moves each answered call's result to the start of the user turn
    ///   that directly follows the call (inserting one if needed), in call
    ///   order; when a call is answered more than once the last result wins.
    ///
    /// Already well-formed histories are left unchanged.
    pub fn normalize_tool_pairing(&mut self, d: &mut Diagnostics) {
        use std::collections::{HashMap, HashSet};

        let mut results: HashMap<String, ToolResult> = HashMap::new();
        let mut announced: HashSet<String> = HashSet::new();
        for m in &self.messages {
            for p in &m.content {
                match p {
                    Part::ToolResult(r) => {
                        results.insert(r.call_id.clone(), r.clone());
                    }
                    Part::ToolCall(c) => {
                        announced.insert(c.id.clone());
                    }
                    _ => {}
                }
            }
        }

        let mut out: Vec<Message> = Vec::with_capacity(self.messages.len());
        let mut pending: Vec<ToolResult> = Vec::new();
        let mut emitted: HashSet<String> = HashSet::new();
        for (mi, m) in std::mem::take(&mut self.messages).into_iter().enumerate() {
            match m.role {
                Role::Assistant => {
                    if !pending.is_empty() {
                        out.push(Message {
                            role: Role::User,
                            content: pending.drain(..).map(Part::ToolResult).collect(),
                        });
                    }
                    let mut content = Vec::with_capacity(m.content.len());
                    for (pi, p) in m.content.into_iter().enumerate() {
                        match p {
                            Part::ToolCall(c) => match results.get(&c.id) {
                                Some(r) => {
                                    if emitted.insert(c.id.clone()) {
                                        pending.push(r.clone());
                                    }
                                    content.push(Part::ToolCall(c));
                                }
                                None => d.push(
                                    "tool_call_unanswered",
                                    format!("messages[{mi}].content[{pi}]"),
                                    format!("call `{}` has no result and was dropped", c.id),
                                ),
                            },
                            other => content.push(other),
                        }
                    }
                    if !content.is_empty() {
                        out.push(Message {
                            role: Role::Assistant,
                            content,
                        });
                    }
                }
                Role::User => {
                    let mut content: Vec<Part> = pending.drain(..).map(Part::ToolResult).collect();
                    for (pi, p) in m.content.into_iter().enumerate() {
                        match p {
                            // Answered results were re-emitted after their call.
                            Part::ToolResult(r) if announced.contains(&r.call_id) => {}
                            Part::ToolResult(r) => d.push(
                                "tool_result_orphaned",
                                format!("messages[{mi}].content[{pi}]"),
                                format!("result for unknown call `{}` was dropped", r.call_id),
                            ),
                            other => content.push(other),
                        }
                    }
                    if !content.is_empty() {
                        out.push(Message {
                            role: Role::User,
                            content,
                        });
                    }
                }
            }
        }
        if !pending.is_empty() {
            out.push(Message {
                role: Role::User,
                content: pending.into_iter().map(Part::ToolResult).collect(),
            });
        }
        self.messages = out;
    }
}

// ---------------------------------------------------------------------------
// Response
// ---------------------------------------------------------------------------

/// A complete generation result.
#[derive(Debug, Clone, PartialEq)]
pub struct Response {
    pub id: String,
    pub model: String,
    /// Text, ToolCall, Thinking and RedactedThinking parts only.
    pub content: Vec<Part>,
    pub stop: StopReason,
    pub usage: Usage,
}

/// Why generation stopped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StopReason {
    EndTurn,
    MaxTokens,
    StopSequence,
    ToolUse,
    ContentFilter,
    /// A vendor reason with no portable meaning, kept for diagnostics.
    Other(String),
}

// ---------------------------------------------------------------------------
// Streaming
// ---------------------------------------------------------------------------

/// A streamed generation event. Decoders turn upstream SSE into these;
/// encoders turn them into the client's SSE.
///
/// Blocks are numbered in order of appearance. A block is opened by its
/// first event (`TextDelta`, `ThinkingDelta` or `ToolCallStart`) and closed
/// by `BlockEnd`.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Start {
        id: String,
        model: String,
    },
    TextDelta {
        index: u32,
        text: String,
    },
    ThinkingDelta {
        index: u32,
        text: String,
    },
    ThinkingSignature {
        index: u32,
        signature: Opaque,
    },
    ToolCallStart {
        index: u32,
        id: String,
        name: String,
    },
    ToolArgumentsDelta {
        index: u32,
        fragment: String,
    },
    BlockEnd {
        index: u32,
    },
    Usage(Usage),
    Stop(StopReason),
    Error {
        message: String,
    },
}

// ---------------------------------------------------------------------------
// Diagnostics and errors
// ---------------------------------------------------------------------------

/// Something a conversion lost or adjusted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    /// Stable code, e.g. `thinking_signature_dropped`.
    pub code: &'static str,
    /// Where in the source it happened, e.g. `messages[2].content[0]`.
    pub path: String,
    pub detail: String,
}

/// Collected diagnostics of one conversion.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Diagnostics(pub Vec<Diagnostic>);

impl Diagnostics {
    pub fn push(&mut self, code: &'static str, path: impl Into<String>, detail: impl Into<String>) {
        self.0.push(Diagnostic {
            code,
            path: path.into(),
            detail: detail.into(),
        });
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Whether any diagnostic has `code`.
    pub fn has(&self, code: &str) -> bool {
        self.0.iter().any(|d| d.code == code)
    }
}

/// A request that cannot be converted. Rendered to the client as 400.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("cannot convert {from} request to {to}: {reason}")]
pub struct Unconvertible {
    pub from: &'static str,
    pub to: &'static str,
    pub reason: String,
}

impl Unconvertible {
    pub fn new(from: Protocol, to: Protocol, reason: impl Into<String>) -> Self {
        Self {
            from: from.as_str(),
            to: to.as_str(),
            reason: reason.into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments_text_to_object() {
        assert_eq!(
            Arguments::Text(r#"{"a":1}"#.into()).to_object(),
            (serde_json::json!({"a":1}), false)
        );
        assert_eq!(
            Arguments::Text(String::new()).to_object(),
            (serde_json::json!({}), false)
        );
        assert_eq!(
            Arguments::Text(r#"{"a":"#.into()).to_object(),
            (serde_json::json!({"_raw": r#"{"a":"#}), true)
        );
        assert_eq!(
            Arguments::Text("[1]".into()).to_object(),
            (serde_json::json!({"_raw": "[1]"}), true)
        );
    }

    #[test]
    fn arguments_object_to_text_keeps_original_text() {
        assert_eq!(
            Arguments::Text(r#"{ "a" : 1 }"#.into()).to_text(),
            r#"{ "a" : 1 }"#
        );
        assert_eq!(
            Arguments::Json(serde_json::json!({"a":1})).to_text(),
            r#"{"a":1}"#
        );
    }

    fn call(id: &str) -> Part {
        Part::ToolCall(ToolCall {
            id: id.into(),
            name: "f".into(),
            arguments: Arguments::Text("{}".into()),
        })
    }

    fn result(id: &str) -> Part {
        Part::ToolResult(ToolResult {
            call_id: id.into(),
            content: vec![Part::Text(id.into())],
            is_error: false,
        })
    }

    fn msg(role: Role, content: Vec<Part>) -> Message {
        Message { role, content }
    }

    fn normalized(messages: Vec<Message>) -> (Vec<Message>, Diagnostics) {
        let mut r = Request {
            messages,
            ..Request::default()
        };
        let mut d = Diagnostics::default();
        r.normalize_tool_pairing(&mut d);
        (r.messages, d)
    }

    #[test]
    fn pairing_well_formed_history_is_unchanged() {
        let history = vec![
            msg(Role::User, vec![Part::Text("q".into())]),
            msg(
                Role::Assistant,
                vec![Part::Text("checking".into()), call("a"), call("b")],
            ),
            msg(
                Role::User,
                vec![result("a"), result("b"), Part::Text("thanks".into())],
            ),
            msg(Role::Assistant, vec![Part::Text("done".into())]),
        ];
        let (out, d) = normalized(history.clone());
        assert_eq!(out, history);
        assert!(d.is_empty());
    }

    #[test]
    fn pairing_moves_result_next_to_its_call() {
        // A developer message (folded away) or plain text landed between call
        // and output: the result must come first in the very next user turn.
        let (out, _) = normalized(vec![
            msg(Role::Assistant, vec![call("a")]),
            msg(Role::User, vec![Part::Text("note".into())]),
            msg(Role::User, vec![result("a")]),
        ]);
        assert_eq!(
            out,
            vec![
                msg(Role::Assistant, vec![call("a")]),
                msg(Role::User, vec![result("a"), Part::Text("note".into())])
            ]
        );
    }

    #[test]
    fn pairing_drops_dangling_calls_and_orphans() {
        let (out, d) = normalized(vec![
            msg(Role::User, vec![result("ghost"), Part::Text("q".into())]),
            msg(Role::Assistant, vec![call("a"), call("b")]),
            msg(Role::User, vec![result("a")]),
            msg(Role::Assistant, vec![call("dangling")]),
        ]);
        assert_eq!(
            out,
            vec![
                msg(Role::User, vec![Part::Text("q".into())]),
                msg(Role::Assistant, vec![call("a")]),
                msg(Role::User, vec![result("a")]),
            ]
        );
        assert!(d.has("tool_result_orphaned") && d.has("tool_call_unanswered"));
    }

    #[test]
    fn pairing_inserts_missing_user_turn() {
        // Call answered, but the result sits after the next assistant turn.
        let (out, _) = normalized(vec![
            msg(Role::Assistant, vec![call("a")]),
            msg(Role::Assistant, vec![Part::Text("hm".into())]),
            msg(Role::User, vec![result("a")]),
        ]);
        assert_eq!(
            out,
            vec![
                msg(Role::Assistant, vec![call("a")]),
                msg(Role::User, vec![result("a")]),
                msg(Role::Assistant, vec![Part::Text("hm".into())]),
            ]
        );
    }

    #[test]
    fn effort_budget_mapping() {
        assert_eq!(Effort::Low.to_budget(None), 1024);
        assert_eq!(Effort::High.to_budget(Some(100)), 24576);
        assert_eq!(Effort::Max.to_budget(Some(10_000)), 8000);
        assert_eq!(
            Effort::Max.to_budget(Some(100)),
            1024,
            "never below Anthropic's minimum"
        );
        assert_eq!(Effort::from_budget(1024), Effort::Low);
        assert_eq!(Effort::from_budget(8192), Effort::Medium);
        assert_eq!(Effort::from_budget(30_000), Effort::High);
    }
}
