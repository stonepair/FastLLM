//! OpenAI Chat streaming: upstream events decoded into IR events, and IR events
//! encoded for the client.

use super::response::{chat_id, stop_from, stop_to, usage_from, usage_to};
use super::*;

// ---------------------------------------------------------------------------
// Streaming: OpenAI Chat upstream -> IR events
// ---------------------------------------------------------------------------

/// Decodes Chat Completions chunks into IR events.
///
/// Chat has no explicit blocks: text, reasoning and each tool call (by its
/// `index`) are treated as blocks the decoder opens on first sight and
/// closes when another kind starts or the stream ends.
#[derive(Debug, Default)]
pub struct StreamDecoder {
    started: bool,
    next: u32,
    /// Currently open block: (IR index, kind).
    open: Option<(u32, ChunkBlock)>,
    /// Upstream tool-call index -> IR block index.
    tools: HashMap<u32, u32>,
    pending_stop: Option<StopReason>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ChunkBlock {
    Text,
    Thinking,
    Tool(u32),
}

impl StreamDecoder {
    /// Handles one chunk; returns the IR events it produces.
    pub fn decode(&mut self, chunk: &o::ChatCompletionChunk, _d: &mut Diagnostics) -> Vec<Event> {
        let mut out = Vec::new();
        if !self.started {
            self.started = true;
            out.push(Event::Start {
                id: chunk.id.clone(),
                model: chunk.model.clone(),
            });
        }
        if let Some(choice) = chunk.choices.iter().find(|c| c.index == 0) {
            let delta = &choice.delta;
            if let Some(r) = delta.reasoning_content.as_ref().filter(|r| !r.is_empty()) {
                let i = self.enter(ChunkBlock::Thinking, &mut out);
                out.push(Event::ThinkingDelta {
                    index: i,
                    text: r.clone(),
                });
            }
            if let Some(t) = delta.content.as_ref().filter(|t| !t.is_empty()) {
                let i = self.enter(ChunkBlock::Text, &mut out);
                out.push(Event::TextDelta {
                    index: i,
                    text: t.clone(),
                });
            }
            for tc in delta.tool_calls.as_ref().into_iter().flatten() {
                let f = tc.function.as_ref();
                if let Some(&i) = self.tools.get(&tc.index) {
                    // Later fragment of a known call (possibly after another
                    // block started): forward to the same IR block.
                    if let Some(args) = f
                        .and_then(|f| f.arguments.as_ref())
                        .filter(|a| !a.is_empty())
                    {
                        out.push(Event::ToolArgumentsDelta {
                            index: i,
                            fragment: args.clone(),
                        });
                    }
                } else {
                    let i = self.enter(ChunkBlock::Tool(tc.index), &mut out);
                    self.tools.insert(tc.index, i);
                    let id = tc
                        .id
                        .as_ref()
                        .cloned()
                        .unwrap_or_else(|| format!("call_{i}"));
                    let name = f.and_then(|f| f.name.as_ref()).cloned().unwrap_or_default();
                    out.push(Event::ToolCallStart { index: i, id, name });
                    if let Some(args) = f
                        .and_then(|f| f.arguments.as_ref())
                        .filter(|a| !a.is_empty())
                    {
                        out.push(Event::ToolArgumentsDelta {
                            index: i,
                            fragment: args.clone(),
                        });
                    }
                }
            }
            if let Some(r) = choice.finish_reason.as_ref() {
                self.close(&mut out);
                // Usage arrives in a later chunk; emit Stop after it.
                self.pending_stop = Some(stop_from(Some(r)));
            }
        }
        if let Some(u) = chunk.usage.as_ref() {
            out.push(Event::Usage(usage_from(
                u,
                chunk.service_tier.as_ref().map(String::as_str),
            )));
        }
        out
    }

    /// Emits trailing events once the upstream stream has ended.
    pub fn finish(&mut self) -> Vec<Event> {
        let mut out = Vec::new();
        self.close(&mut out);
        if let Some(s) = self.pending_stop.take() {
            out.push(Event::Stop(s));
        }
        out
    }

    fn enter(&mut self, kind: ChunkBlock, out: &mut Vec<Event>) -> u32 {
        if let Some((i, k)) = self.open
            && k == kind
        {
            return i;
        }
        self.close(out);
        let i = self.next;
        self.next += 1;
        self.open = Some((i, kind));
        i
    }

    fn close(&mut self, out: &mut Vec<Event>) {
        if let Some((i, _)) = self.open.take() {
            out.push(Event::BlockEnd { index: i });
        }
    }
}

// ---------------------------------------------------------------------------
// Streaming: IR events -> OpenAI Chat client
// ---------------------------------------------------------------------------

/// Encodes IR events as Chat Completions chunks.
#[derive(Debug)]
pub struct StreamEncoder {
    id: String,
    client_model: String,
    created: i64,
    sent_role: bool,
    /// IR block index -> Chat tool-call index.
    tools: HashMap<u32, u32>,
    usage: Usage,
    stop: Option<StopReason>,
    finished: bool,
}

impl StreamEncoder {
    pub fn new(client_model: impl Into<String>, created: i64) -> Self {
        Self {
            id: String::new(),
            client_model: client_model.into(),
            created,
            sent_role: false,
            tools: HashMap::new(),
            usage: Usage::default(),
            stop: None,
            finished: false,
        }
    }

    /// Handles one IR event; returns the chunks to send.
    pub fn encode(&mut self, ev: Event, d: &mut Diagnostics) -> Vec<o::ChatCompletionChunk> {
        let mut delta = o::Delta::default();
        match ev {
            Event::Start { id, .. } => {
                self.id = chat_id(&id);
                return Vec::new();
            }
            Event::TextDelta { text, .. } => delta.content = Nullable::Value(text),
            Event::ThinkingDelta { text, .. } => delta.reasoning_content = Nullable::Value(text),
            Event::ThinkingSignature { index, .. } => {
                d.push(
                    "thinking_signature_dropped",
                    format!("block[{index}]"),
                    "Chat Completions cannot carry reasoning signatures",
                );
                return Vec::new();
            }
            Event::ToolCallStart { index, id, name } => {
                let n = u32::try_from(self.tools.len()).unwrap_or(u32::MAX);
                self.tools.insert(index, n);
                delta.tool_calls = Nullable::Value(vec![o::ToolCallDelta {
                    index: n,
                    id: Nullable::Value(openai_tool_id(&id)),
                    kind: Nullable::Value("function".into()),
                    function: Nullable::Value(o::FunctionCallDelta {
                        name: Nullable::Value(name),
                        arguments: Nullable::Value(String::new()),
                        extra: Map::new(),
                    }),
                    extra: Map::new(),
                }]);
            }
            Event::ToolArgumentsDelta { index, fragment } => {
                let Some(&n) = self.tools.get(&index) else {
                    return Vec::new();
                };
                delta.tool_calls = Nullable::Value(vec![o::ToolCallDelta {
                    index: n,
                    id: Nullable::Absent,
                    kind: Nullable::Absent,
                    function: Nullable::Value(o::FunctionCallDelta {
                        name: Nullable::Absent,
                        arguments: Nullable::Value(fragment),
                        extra: Map::new(),
                    }),
                    extra: Map::new(),
                }]);
            }
            Event::Usage(u) => {
                self.usage.merge(u);
                return Vec::new();
            }
            Event::Stop(s) => {
                self.stop = Some(s);
                return Vec::new();
            }
            Event::BlockEnd { .. } => return Vec::new(),
            Event::Error { message } => {
                d.push("upstream_stream_error", "stream", message);
                return Vec::new();
            }
        }
        if !self.sent_role {
            self.sent_role = true;
            delta.role = Nullable::Value("assistant".into());
        }
        vec![self.chunk(delta, Nullable::Null, Nullable::Absent)]
    }

    /// Final chunks: finish reason, then usage. Call once after the upstream
    /// stream ends; the SSE layer appends `data: [DONE]`.
    pub fn finish(&mut self) -> Vec<o::ChatCompletionChunk> {
        if self.finished {
            return Vec::new();
        }
        self.finished = true;
        let stop = stop_to(self.stop.as_ref().unwrap_or(&StopReason::EndTurn));
        let mut last = self.chunk(o::Delta::default(), Nullable::Value(stop), Nullable::Absent);
        if !self.sent_role {
            last.choices[0].delta.role = Nullable::Value("assistant".into());
        }
        let mut usage = self.chunk(
            o::Delta::default(),
            Nullable::Null,
            Nullable::Value(usage_to(&self.usage)),
        );
        usage.choices.clear();
        vec![last, usage]
    }

    fn chunk(
        &self,
        delta: o::Delta,
        finish: Nullable<o::FinishReason>,
        usage: Nullable<o::Usage>,
    ) -> o::ChatCompletionChunk {
        o::ChatCompletionChunk {
            id: if self.id.is_empty() {
                "chatcmpl-stream".into()
            } else {
                self.id.clone()
            },
            object: "chat.completion.chunk".into(),
            created: self.created,
            model: self.client_model.clone(),
            choices: vec![o::ChunkChoice {
                index: 0,
                delta,
                finish_reason: finish,
                logprobs: Nullable::Absent,
                extra: Map::new(),
            }],
            usage,
            system_fingerprint: Nullable::Absent,
            service_tier: Nullable::Absent,
            extra: Map::new(),
        }
    }
}
