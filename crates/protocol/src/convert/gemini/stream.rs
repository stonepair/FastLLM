//! Gemini streaming: upstream events decoded into IR events, and IR events
//! encoded for the client.

use super::response::{client_signature, stop_from, stop_to, usage_from, usage_to};
use super::*;

// ---------------------------------------------------------------------------
// Streaming: Gemini upstream -> IR events
// ---------------------------------------------------------------------------

/// Decodes `streamGenerateContent` chunks into IR events. Gemini has no
/// block structure, so a new IR block starts whenever the part kind
/// changes (text, thought, or a new function call).
#[derive(Debug, Default)]
pub struct StreamDecoder {
    started: bool,
    next: u32,
    open: Option<(u32, Kind)>,
    calls: u32,
    usage: Usage,
    stop: Option<StopReason>,
    saw_call: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Text,
    Thought,
    Call,
}

impl StreamDecoder {
    /// Handles one chunk; returns the IR events it produces.
    pub fn decode(
        &mut self,
        chunk: &g::GenerateContentResponse,
        _d: &mut Diagnostics,
    ) -> Vec<Event> {
        let mut out = Vec::new();
        if !self.started {
            self.started = true;
            out.push(Event::Start {
                id: chunk.response_id.clone().unwrap_or_default(),
                model: chunk.model_version.clone().unwrap_or_default(),
            });
        }
        let cand = chunk
            .candidates
            .as_deref()
            .unwrap_or_default()
            .iter()
            .find(|c| c.index.unwrap_or(0) == 0);
        if let Some(c) = cand {
            for p in c.content.iter().flat_map(|c| c.parts.iter().flatten()) {
                self.part(p, &mut out);
            }
            if let Some(r) = c.finish_reason.as_ref() {
                self.stop = Some(stop_from(Some(r)));
            }
        }
        if let Some(u) = chunk.usage_metadata.as_ref() {
            // Cumulative: the latest chunk carries the totals so far.
            self.usage = usage_from(u);
        }
        out
    }

    /// Emits trailing events once the upstream stream has ended.
    pub fn finish(&mut self) -> Vec<Event> {
        let mut out = Vec::new();
        self.close(&mut out);
        out.push(Event::Usage(self.usage));
        let stop = match self.stop.take() {
            Some(StopReason::EndTurn) | None if self.saw_call => StopReason::ToolUse,
            Some(s) => s,
            None => StopReason::EndTurn,
        };
        out.push(Event::Stop(stop));
        out
    }

    fn part(&mut self, p: &g::Part, out: &mut Vec<Event>) {
        let sig = p
            .thought_signature
            .as_deref()
            .filter(|s| *s != BYPASS_SIGNATURE)
            .map(|s| {
                unwrap_reasoning(s).unwrap_or_else(|| {
                    Some(Opaque {
                        vendor: Vendor::Google,
                        data: s.to_owned(),
                    })
                })
            });
        if let Some(c) = &p.function_call {
            // A signature on a call is emitted as its own signed thinking
            // block first, mirroring the non-streaming decoder.
            if let Some(Some(sig)) = sig {
                self.signed_block(sig, out);
            }
            self.close(out);
            let i = self.open_block(Kind::Call);
            self.calls += 1;
            self.saw_call = true;
            let id =
                c.id.clone()
                    .unwrap_or_else(|| format!("call_{}", self.calls));
            out.push(Event::ToolCallStart {
                index: i,
                id,
                name: c.name.clone(),
            });
            let args = c.args.clone().unwrap_or_else(|| Value::Object(Map::new()));
            out.push(Event::ToolArgumentsDelta {
                index: i,
                fragment: args.to_string(),
            });
            // Gemini sends a whole call in one part.
            self.close(out);
            return;
        }
        if let Some(t) = &p.text {
            let kind = if p.thought == Some(true) {
                Kind::Thought
            } else {
                Kind::Text
            };
            let i = self.enter(kind, out);
            if !t.is_empty() {
                out.push(if kind == Kind::Thought {
                    Event::ThinkingDelta {
                        index: i,
                        text: t.clone(),
                    }
                } else {
                    Event::TextDelta {
                        index: i,
                        text: t.clone(),
                    }
                });
            }
            if let Some(Some(sig)) = sig {
                if kind == Kind::Thought {
                    out.push(Event::ThinkingSignature {
                        index: i,
                        signature: sig,
                    });
                } else {
                    // Signature on the final text part: carry it as a signed
                    // (empty) thinking block so it is not lost.
                    self.signed_block(sig, out);
                }
            }
        }
    }

    /// A reasoning block holding only a signature. The empty delta opens
    /// the block for encoders that open blocks on their first delta.
    fn signed_block(&mut self, signature: Opaque, out: &mut Vec<Event>) {
        self.close(out);
        let index = self.open_block(Kind::Thought);
        out.push(Event::ThinkingDelta {
            index,
            text: String::new(),
        });
        out.push(Event::ThinkingSignature { index, signature });
        self.close(out);
    }

    fn enter(&mut self, kind: Kind, out: &mut Vec<Event>) -> u32 {
        if let Some((i, k)) = self.open
            && k == kind
        {
            return i;
        }
        self.close(out);
        self.open_block(kind)
    }

    fn open_block(&mut self, kind: Kind) -> u32 {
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
// Streaming: IR events -> Gemini client
// ---------------------------------------------------------------------------

/// Encodes IR events as `streamGenerateContent` chunks. Text and thought
/// deltas are forwarded as they arrive; a function call is held until its
/// arguments are complete, because Gemini sends a call in one part.
#[derive(Debug)]
pub struct StreamEncoder {
    id: String,
    model: String,
    calls: HashMap<u32, (String, String, String)>,
    pending_signature: Option<String>,
    usage: Usage,
    stop: Option<StopReason>,
    saw_call: bool,
    finished: bool,
}

impl StreamEncoder {
    pub fn new(client_model: impl Into<String>) -> Self {
        Self {
            id: String::new(),
            model: client_model.into(),
            calls: HashMap::new(),
            pending_signature: None,
            usage: Usage::default(),
            stop: None,
            saw_call: false,
            finished: false,
        }
    }

    /// Handles one IR event; returns the chunks to send.
    pub fn encode(&mut self, ev: Event, d: &mut Diagnostics) -> Vec<g::GenerateContentResponse> {
        let part = match ev {
            Event::Start { id, .. } => {
                self.id = id;
                return Vec::new();
            }
            Event::TextDelta { text, .. } => g::Part {
                text: Some(text),
                ..g::Part::default()
            },
            Event::ThinkingDelta { text, .. } => g::Part {
                text: Some(text),
                thought: Some(true),
                ..g::Part::default()
            },
            Event::ThinkingSignature { signature, .. } => {
                self.pending_signature = client_signature(Some(&signature));
                return Vec::new();
            }
            Event::ToolCallStart { index, id, name } => {
                self.calls.insert(index, (id, name, String::new()));
                return Vec::new();
            }
            Event::ToolArgumentsDelta { index, fragment } => {
                if let Some(c) = self.calls.get_mut(&index) {
                    c.2.push_str(&fragment);
                }
                return Vec::new();
            }
            Event::BlockEnd { index } => {
                let Some((id, name, args)) = self.calls.remove(&index) else {
                    return Vec::new();
                };
                self.saw_call = true;
                let (args, wrapped) = Arguments::Text(args).to_object();
                if wrapped {
                    d.push(
                        "tool_arguments_not_json",
                        format!("block[{index}]"),
                        "arguments were not a JSON object",
                    );
                }
                g::Part {
                    function_call: Some(g::FunctionCall {
                        name,
                        args: Some(args),
                        id: Some(id),
                        extra: Map::new(),
                    }),
                    thought_signature: self.pending_signature.take(),
                    ..g::Part::default()
                }
            }
            Event::Usage(u) => {
                self.usage.merge(u);
                return Vec::new();
            }
            Event::Stop(s) => {
                self.stop = Some(s);
                return Vec::new();
            }
            Event::Error { message } => {
                d.push("upstream_stream_error", "stream", message);
                return Vec::new();
            }
        };
        vec![self.chunk(vec![part], None, None)]
    }

    /// Final chunk with the finish reason and usage. Call once after the
    /// upstream stream ends.
    pub fn finish(&mut self) -> Vec<g::GenerateContentResponse> {
        if self.finished {
            return Vec::new();
        }
        self.finished = true;
        let stop = stop_to(
            self.stop.as_ref().unwrap_or(&StopReason::EndTurn),
            self.saw_call,
        );
        // A trailing signature (e.g. on the last text) rides on an empty
        // text part, as Gemini itself does.
        let parts = match self.pending_signature.take() {
            Some(sig) => vec![g::Part {
                text: Some(String::new()),
                thought_signature: Some(sig),
                ..g::Part::default()
            }],
            None => Vec::new(),
        };
        vec![self.chunk(parts, Some(stop), Some(usage_to(&self.usage)))]
    }

    fn chunk(
        &self,
        parts: Vec<g::Part>,
        finish: Option<g::FinishReason>,
        usage: Option<g::UsageMetadata>,
    ) -> g::GenerateContentResponse {
        g::GenerateContentResponse {
            candidates: Some(vec![g::Candidate {
                content: Some(g::Content {
                    role: Some("model".into()),
                    parts: Some(parts),
                    extra: Map::new(),
                }),
                finish_reason: finish,
                index: Some(0),
                finish_message: None,
                extra: Map::new(),
            }]),
            prompt_feedback: None,
            usage_metadata: usage,
            model_version: Some(self.model.clone()),
            response_id: (!self.id.is_empty()).then(|| self.id.clone()),
            extra: Map::new(),
        }
    }
}
