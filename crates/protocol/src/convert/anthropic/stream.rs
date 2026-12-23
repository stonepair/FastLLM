//! Anthropic Messages streaming: upstream events decoded into IR events, and IR events
//! encoded for the client.

use super::response::{anthropic_message_id, stop_from, stop_to, usage_from};
use super::*;

// ---------------------------------------------------------------------------
// Streaming: Anthropic upstream -> IR events
// ---------------------------------------------------------------------------

/// Decodes Anthropic stream events into IR events.
#[derive(Debug, Default)]
pub struct StreamDecoder {
    /// Upstream block index -> kind, to route deltas.
    blocks: HashMap<u32, BlockKind>,
    usage: Usage,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BlockKind {
    Text,
    Thinking,
    Tool,
    Ignored,
}

impl StreamDecoder {
    /// Handles one event; returns the IR events it produces.
    pub fn decode(&mut self, ev: &a::StreamEvent, d: &mut Diagnostics) -> Vec<Event> {
        match ev {
            a::StreamEvent::MessageStart { message, .. } => {
                self.usage = usage_from(&message.usage);
                vec![Event::Start {
                    id: message.id.clone(),
                    model: message.model.clone(),
                }]
            }
            a::StreamEvent::ContentBlockStart {
                index,
                content_block,
                ..
            } => {
                let (kind, events) = match content_block {
                    a::ContentBlock::Text(t) => {
                        let mut e = Vec::new();
                        if !t.text.is_empty() {
                            e.push(Event::TextDelta {
                                index: *index,
                                text: t.text.clone(),
                            });
                        }
                        (BlockKind::Text, e)
                    }
                    a::ContentBlock::Thinking(t) => {
                        let mut e = Vec::new();
                        if !t.thinking.is_empty() {
                            e.push(Event::ThinkingDelta {
                                index: *index,
                                text: t.thinking.clone(),
                            });
                        }
                        (BlockKind::Thinking, e)
                    }
                    a::ContentBlock::RedactedThinking(_) => (BlockKind::Ignored, Vec::new()),
                    a::ContentBlock::ToolUse(t) => (
                        BlockKind::Tool,
                        vec![Event::ToolCallStart {
                            index: *index,
                            id: t.id.clone(),
                            name: t.name.clone(),
                        }],
                    ),
                    _ => {
                        d.push(
                            "stream_block_dropped",
                            format!("content_block[{index}]"),
                            "block type has no portable form",
                        );
                        (BlockKind::Ignored, Vec::new())
                    }
                };
                self.blocks.insert(*index, kind);
                events
            }
            a::StreamEvent::ContentBlockDelta { index, delta, .. } => {
                let kind = self
                    .blocks
                    .get(index)
                    .copied()
                    .unwrap_or(BlockKind::Ignored);
                match (kind, delta) {
                    (BlockKind::Text, a::BlockDelta::TextDelta { text, .. }) => {
                        vec![Event::TextDelta {
                            index: *index,
                            text: text.clone(),
                        }]
                    }
                    (BlockKind::Thinking, a::BlockDelta::ThinkingDelta { thinking, .. }) => {
                        vec![Event::ThinkingDelta {
                            index: *index,
                            text: thinking.clone(),
                        }]
                    }
                    (BlockKind::Thinking, a::BlockDelta::SignatureDelta { signature, .. }) => {
                        vec![Event::ThinkingSignature {
                            index: *index,
                            signature: Opaque {
                                vendor: Vendor::Anthropic,
                                data: signature.clone(),
                            },
                        }]
                    }
                    (BlockKind::Tool, a::BlockDelta::InputJsonDelta { partial_json, .. }) => {
                        vec![Event::ToolArgumentsDelta {
                            index: *index,
                            fragment: partial_json.clone(),
                        }]
                    }
                    _ => Vec::new(),
                }
            }
            a::StreamEvent::ContentBlockStop { index, .. } => match self.blocks.get(index) {
                Some(BlockKind::Ignored) | None => Vec::new(),
                Some(_) => vec![Event::BlockEnd { index: *index }],
            },
            a::StreamEvent::MessageDelta { delta, usage, .. } => {
                let mut out = Vec::new();
                if let Some(u) = usage {
                    let reasoning = u
                        .output_tokens_details
                        .as_ref()
                        .map_or(0, |x| x.thinking_tokens);
                    self.usage.merge(Usage {
                        input: u.input_tokens.as_ref().copied().unwrap_or(0),
                        cache_read: u.cache_read_input_tokens.as_ref().copied().unwrap_or(0),
                        cache_write: u.cache_creation_input_tokens.as_ref().copied().unwrap_or(0),
                        // The TTL split is only in `message_start`; merge
                        // keeps it.
                        cache_write_long: 0,
                        output: u.output_tokens.saturating_sub(reasoning),
                        reasoning,
                        speed_tier: SpeedTier::default(),
                        ..Usage::default()
                    });
                    out.push(Event::Usage(self.usage));
                }
                if let Some(r) = delta.stop_reason.as_ref() {
                    out.push(Event::Stop(stop_from(Some(r))));
                }
                out
            }
            a::StreamEvent::Error { error, .. } => vec![Event::Error {
                message: error.message.clone(),
            }],
            a::StreamEvent::MessageStop { .. }
            | a::StreamEvent::Ping { .. }
            | a::StreamEvent::Other(_) => Vec::new(),
        }
    }
}

// ---------------------------------------------------------------------------
// Streaming: IR events -> Anthropic client
// ---------------------------------------------------------------------------

/// Encodes IR events as Anthropic stream events.
///
/// Anthropic requires every block to be opened with `content_block_start`
/// and closed before the next one starts, so the encoder renumbers blocks
/// densely from 0 and closes any open block when another begins.
#[derive(Debug)]
pub struct StreamEncoder {
    client_model: String,
    started: bool,
    open: Option<(u32, BlockKind)>,
    /// Source block index -> client block index.
    remap: HashMap<u32, u32>,
    next: u32,
    usage: Usage,
    stop: Option<StopReason>,
    finished: bool,
    /// Client thinking blocks that already received a signature.
    signed: std::collections::HashSet<u32>,
}

impl StreamEncoder {
    pub fn new(client_model: impl Into<String>) -> Self {
        Self {
            client_model: client_model.into(),
            started: false,
            open: None,
            remap: HashMap::new(),
            next: 0,
            usage: Usage::default(),
            stop: None,
            finished: false,
            signed: std::collections::HashSet::new(),
        }
    }

    /// Handles one IR event; returns the Anthropic events to send.
    pub fn encode(&mut self, ev: Event, d: &mut Diagnostics) -> Vec<a::StreamEvent> {
        let mut out = Vec::new();
        match ev {
            Event::Start { id, .. } => self.start(&id, &mut out),
            Event::TextDelta { index, text } => {
                let i = self.block(index, BlockKind::Text, &mut out, || {
                    a::ContentBlock::Text(empty_text())
                });
                out.push(delta(
                    i,
                    a::BlockDelta::TextDelta {
                        text,
                        extra: Map::new(),
                    },
                ));
            }
            Event::ThinkingDelta { index, text } => {
                let i = self.block(index, BlockKind::Thinking, &mut out, || {
                    a::ContentBlock::Thinking(a::ThinkingBlock {
                        thinking: String::new(),
                        signature: String::new(),
                        extra: Map::new(),
                    })
                });
                out.push(delta(
                    i,
                    a::BlockDelta::ThinkingDelta {
                        thinking: text,
                        extra: Map::new(),
                    },
                ));
            }
            Event::ThinkingSignature { index, signature } => {
                // The client replays the block verbatim: Anthropic's own
                // signature as-is, any other vendor's in the gateway
                // envelope so it is recovered on the next turn.
                if let Some(&i) = self.remap.get(&index) {
                    let signature = if signature.vendor == Vendor::Anthropic {
                        signature.data
                    } else {
                        wrap_reasoning(Some(&signature))
                    };
                    self.signed.insert(i);
                    out.push(delta(
                        i,
                        a::BlockDelta::SignatureDelta {
                            signature,
                            extra: Map::new(),
                        },
                    ));
                } else {
                    d.push(
                        "thinking_signature_dropped",
                        format!("block[{index}]"),
                        "signature arrived outside its block",
                    );
                }
            }
            Event::ToolCallStart { index, id, name } => {
                let id = anthropic_tool_id(&id);
                self.block(index, BlockKind::Tool, &mut out, || {
                    a::ContentBlock::ToolUse(a::ToolUseBlock {
                        id,
                        name,
                        input: Value::Object(Map::new()),
                        cache_control: None,
                        extra: Map::new(),
                    })
                });
            }
            Event::ToolArgumentsDelta { index, fragment } => {
                if let Some(&i) = self.remap.get(&index) {
                    out.push(delta(
                        i,
                        a::BlockDelta::InputJsonDelta {
                            partial_json: fragment,
                            extra: Map::new(),
                        },
                    ));
                }
            }
            Event::BlockEnd { index } => {
                if self
                    .open
                    .is_some_and(|(i, _)| self.remap.get(&index) == Some(&i))
                {
                    self.close(&mut out);
                }
            }
            Event::Usage(u) => self.usage.merge(u),
            Event::Stop(s) => self.stop = Some(s),
            Event::Error { message } => {
                out.push(a::StreamEvent::Error {
                    error: a::ErrorDetail {
                        kind: a::ErrorType::ApiError,
                        message,
                        extra: Map::new(),
                    },
                    extra: Map::new(),
                });
            }
        }
        out
    }

    /// Emits a complete hosted-tool block from a provider-specific adapter.
    pub fn complete_block(&mut self, mut content_block: a::ContentBlock) -> Vec<a::StreamEvent> {
        let mut out = Vec::new();
        self.start("stream", &mut out);
        self.close(&mut out);
        let index = self.next;
        self.next += 1;
        let arguments = match &mut content_block {
            a::ContentBlock::ServerToolUse(tool) => Some(std::mem::replace(
                &mut tool.input,
                Value::Object(Map::new()),
            )),
            _ => None,
        };
        out.push(a::StreamEvent::ContentBlockStart {
            index,
            content_block,
            extra: Map::new(),
        });
        if let Some(arguments) = arguments {
            out.push(delta(
                index,
                a::BlockDelta::InputJsonDelta {
                    partial_json: arguments.to_string(),
                    extra: Map::new(),
                },
            ));
        }
        out.push(a::StreamEvent::ContentBlockStop {
            index,
            extra: Map::new(),
        });
        out
    }

    /// Emits the closing events. Call once after the upstream stream ends.
    pub fn finish(&mut self) -> Vec<a::StreamEvent> {
        let mut out = Vec::new();
        if self.finished {
            return out;
        }
        self.finished = true;
        self.start("stream", &mut out);
        self.close(&mut out);
        out.push(a::StreamEvent::MessageDelta {
            delta: a::MessageDelta {
                stop_reason: Nullable::Value(stop_to(
                    self.stop.as_ref().unwrap_or(&StopReason::EndTurn),
                )),
                stop_sequence: Nullable::Null,
                ..a::MessageDelta::default()
            },
            usage: Some(a::DeltaUsage {
                output_tokens: self.usage.total_output(),
                input_tokens: Nullable::Value(self.usage.input),
                cache_read_input_tokens: if self.usage.cache_read > 0 {
                    Nullable::Value(self.usage.cache_read)
                } else {
                    Nullable::Absent
                },
                cache_creation_input_tokens: if self.usage.cache_write > 0 {
                    Nullable::Value(self.usage.cache_write)
                } else {
                    Nullable::Absent
                },
                server_tool_use: super::response::server_tool_usage(&self.usage),
                ..a::DeltaUsage::default()
            }),
            extra: Map::new(),
        });
        out.push(a::StreamEvent::MessageStop { extra: Map::new() });
        out
    }

    fn start(&mut self, id: &str, out: &mut Vec<a::StreamEvent>) {
        if self.started {
            return;
        }
        self.started = true;
        out.push(a::StreamEvent::MessageStart {
            message: Box::new(a::MessagesResponse {
                id: anthropic_message_id(id),
                kind: "message".into(),
                role: "assistant".into(),
                model: self.client_model.clone(),
                content: Vec::new(),
                stop_reason: Nullable::Null,
                stop_sequence: Nullable::Null,
                stop_details: Nullable::Absent,
                usage: a::Usage::default(),
                extra: Map::new(),
            }),
            extra: Map::new(),
        });
    }

    /// Client index for source block `index`, opening it if needed.
    fn block(
        &mut self,
        index: u32,
        kind: BlockKind,
        out: &mut Vec<a::StreamEvent>,
        make: impl FnOnce() -> a::ContentBlock,
    ) -> u32 {
        self.start("stream", out);
        if let Some(&i) = self.remap.get(&index)
            && self.open == Some((i, kind))
        {
            return i;
        }
        self.close(out);
        let i = self.next;
        self.next += 1;
        self.remap.insert(index, i);
        self.open = Some((i, kind));
        out.push(a::StreamEvent::ContentBlockStart {
            index: i,
            content_block: make(),
            extra: Map::new(),
        });
        i
    }

    fn close(&mut self, out: &mut Vec<a::StreamEvent>) {
        if let Some((i, kind)) = self.open.take() {
            // Unsigned reasoning (e.g. DeepSeek reasoning_content) still
            // needs a signature the client can replay.
            if kind == BlockKind::Thinking && !self.signed.contains(&i) {
                out.push(delta(
                    i,
                    a::BlockDelta::SignatureDelta {
                        signature: wrap_reasoning(None),
                        extra: Map::new(),
                    },
                ));
            }
            out.push(a::StreamEvent::ContentBlockStop {
                index: i,
                extra: Map::new(),
            });
        }
    }
}

fn empty_text() -> a::TextBlock {
    a::TextBlock {
        text: String::new(),
        cache_control: None,
        citations: Nullable::Absent,
        extra: Map::new(),
    }
}

fn delta(index: u32, delta: a::BlockDelta) -> a::StreamEvent {
    a::StreamEvent::ContentBlockDelta {
        index,
        delta,
        extra: Map::new(),
    }
}
