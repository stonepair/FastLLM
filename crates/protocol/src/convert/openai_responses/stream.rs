//! OpenAI Responses streaming: upstream events decoded into IR events, and IR events
//! encoded for the client.

use super::response::{output_message, response_id, response_object, stop_from, usage_from};
use super::*;

// ---------------------------------------------------------------------------
// Streaming: Responses upstream -> IR events
// ---------------------------------------------------------------------------

/// Decodes Responses stream events into IR events. Each output item (and
/// each content part of a message) becomes one IR block.
#[derive(Debug, Default)]
pub struct StreamDecoder {
    started: bool,
    next: u32,
    /// (output_index, content_index or u32::MAX for whole items) -> block.
    blocks: HashMap<(u32, u32), u32>,
    /// output_index -> block, for function calls and reasoning items.
    items: HashMap<u32, u32>,
    /// Reasoning items whose summary text was streamed, by output index.
    reasoning_text_seen: HashMap<u32, bool>,
}

impl StreamDecoder {
    /// Handles one event; returns the IR events it produces.
    pub fn decode(&mut self, ev: &r::StreamEvent, d: &mut Diagnostics) -> Vec<Event> {
        let mut out = Vec::new();
        match ev {
            r::StreamEvent::Created(e)
            | r::StreamEvent::InProgress(e)
            | r::StreamEvent::Queued(e) => {
                if !self.started {
                    self.started = true;
                    out.push(Event::Start {
                        id: e.response.id.clone(),
                        model: e.response.model.clone(),
                    });
                }
            }
            r::StreamEvent::OutputItemAdded(e) => match &e.item {
                r::Item::FunctionCall(c) => {
                    let i = self.new_block();
                    self.items.insert(e.output_index, i);
                    out.push(Event::ToolCallStart {
                        index: i,
                        id: c.call_id.clone(),
                        name: c.name.clone(),
                    });
                    if !c.arguments.is_empty() {
                        out.push(Event::ToolArgumentsDelta {
                            index: i,
                            fragment: c.arguments.clone(),
                        });
                    }
                }
                r::Item::Reasoning(_) => {
                    let i = self.new_block();
                    self.items.insert(e.output_index, i);
                }
                r::Item::Message(_) => {}
                _ => d.push(
                    "stream_item_dropped",
                    format!("output[{}]", e.output_index),
                    "item type has no portable form",
                ),
            },
            r::StreamEvent::OutputTextDelta(e) | r::StreamEvent::RefusalDelta(e) => {
                let i = self.part_block(e.output_index, e.content_index);
                out.push(Event::TextDelta {
                    index: i,
                    text: e.delta.clone(),
                });
            }
            r::StreamEvent::ReasoningSummaryTextDelta(e) => {
                if let Some(&i) = self.items.get(&e.output_index) {
                    self.reasoning_text_seen.insert(e.output_index, true);
                    out.push(Event::ThinkingDelta {
                        index: i,
                        text: e.delta.clone(),
                    });
                }
            }
            r::StreamEvent::ReasoningTextDelta(e) => {
                if let Some(&i) = self.items.get(&e.output_index) {
                    self.reasoning_text_seen.insert(e.output_index, true);
                    out.push(Event::ThinkingDelta {
                        index: i,
                        text: e.delta.clone(),
                    });
                }
            }
            r::StreamEvent::FunctionCallArgumentsDelta(e) => {
                if let Some(&i) = self.items.get(&e.output_index) {
                    out.push(Event::ToolArgumentsDelta {
                        index: i,
                        fragment: e.delta.clone(),
                    });
                }
            }
            r::StreamEvent::ContentPartDone(e) => {
                if let Some(&i) = self.blocks.get(&(e.output_index, e.content_index)) {
                    out.push(Event::BlockEnd { index: i });
                }
            }
            r::StreamEvent::OutputItemDone(e) => {
                if let Some(&i) = self.items.get(&e.output_index) {
                    if let r::Item::Reasoning(rs) = &e.item {
                        // Summary text may only appear here when not streamed.
                        if !self
                            .reasoning_text_seen
                            .get(&e.output_index)
                            .copied()
                            .unwrap_or(false)
                            && let Some(Part::Thinking { text, .. }) = decode_reasoning(rs)
                        {
                            out.push(Event::ThinkingDelta { index: i, text });
                        }
                        if let Some(enc) = rs.encrypted_content.as_ref() {
                            let sig = unwrap_reasoning(enc).unwrap_or_else(|| {
                                Some(Opaque {
                                    vendor: Vendor::OpenAi,
                                    data: enc.clone(),
                                })
                            });
                            if let Some(sig) = sig {
                                out.push(Event::ThinkingSignature {
                                    index: i,
                                    signature: sig,
                                });
                            }
                        }
                    }
                    out.push(Event::BlockEnd { index: i });
                }
            }
            r::StreamEvent::Completed(e)
            | r::StreamEvent::Incomplete(e)
            | r::StreamEvent::Failed(e) => {
                if let Some(u) = e.response.usage.as_ref() {
                    out.push(Event::Usage(usage_from(
                        u,
                        e.response.service_tier.as_ref(),
                    )));
                }
                let has_calls = !self.items.is_empty()
                    && e.response
                        .output
                        .iter()
                        .any(|i| matches!(i, r::Item::FunctionCall(_)));
                if let Some(err) = e.response.error.as_ref() {
                    out.push(Event::Error {
                        message: err.message.clone(),
                    });
                }
                out.push(Event::Stop(stop_from(&e.response, has_calls)));
            }
            r::StreamEvent::Error(e) => out.push(Event::Error {
                message: e.message.clone(),
            }),
            _ => {}
        }
        out
    }

    fn new_block(&mut self) -> u32 {
        let i = self.next;
        self.next += 1;
        i
    }

    fn part_block(&mut self, output_index: u32, content_index: u32) -> u32 {
        if let Some(&i) = self.blocks.get(&(output_index, content_index)) {
            return i;
        }
        let i = self.new_block();
        self.blocks.insert((output_index, content_index), i);
        i
    }
}

// ---------------------------------------------------------------------------
// Streaming: IR events -> Responses client
// ---------------------------------------------------------------------------

/// Encodes IR events as Responses stream events.
///
/// Every event carries a strictly increasing `sequence_number`. Each IR
/// block becomes one output item, opened with `output_item.added` and
/// closed with the matching `.done` events before the next item starts,
/// as the Responses SDKs expect; `response.completed` carries the full
/// output and usage.
#[derive(Debug)]
pub struct StreamEncoder {
    id: String,
    model: String,
    created: i64,
    seq: u64,
    started: bool,
    output: Vec<r::Item>,
    open: Option<OpenItem>,
    /// IR block index -> output index, for argument deltas and signatures.
    by_block: HashMap<u32, u32>,
    usage: Usage,
    stop: Option<StopReason>,
    finished: bool,
}

#[derive(Debug)]
enum OpenItem {
    Text {
        block: u32,
        output_index: u32,
        item_id: String,
        text: String,
    },
    Reasoning {
        block: u32,
        output_index: u32,
        item_id: String,
        text: String,
        signature: Option<Opaque>,
    },
    Call {
        block: u32,
        output_index: u32,
        item_id: String,
        call_id: String,
        name: String,
        args: String,
    },
}

impl StreamEncoder {
    pub fn new(client_model: impl Into<String>, created: i64) -> Self {
        Self {
            id: String::new(),
            model: client_model.into(),
            created,
            seq: 0,
            started: false,
            output: Vec::new(),
            open: None,
            by_block: HashMap::new(),
            usage: Usage::default(),
            stop: None,
            finished: false,
        }
    }

    /// Handles one IR event; returns the Responses events to send.
    pub fn encode(&mut self, ev: Event, d: &mut Diagnostics) -> Vec<r::StreamEvent> {
        let mut out = Vec::new();
        match ev {
            Event::Start { id, .. } => {
                self.id = response_id(&id);
                self.start(&mut out);
            }
            Event::TextDelta { index, text } => {
                self.start(&mut out);
                if !matches!(&self.open, Some(OpenItem::Text { block, .. }) if *block == index) {
                    self.close(&mut out);
                    self.open_text(index, &mut out);
                }
                if let Some(OpenItem::Text {
                    output_index,
                    item_id,
                    text: acc,
                    ..
                }) = &mut self.open
                {
                    acc.push_str(&text);
                    let (oi, id) = (*output_index, item_id.clone());
                    let seq = self.next_seq();
                    out.push(r::StreamEvent::OutputTextDelta(r::DeltaEvent {
                        item_id: id,
                        output_index: oi,
                        content_index: 0,
                        delta: text,
                        sequence_number: seq,
                        extra: Map::new(),
                    }));
                }
            }
            Event::ThinkingDelta { index, text } => {
                self.start(&mut out);
                if !matches!(&self.open, Some(OpenItem::Reasoning { block, .. }) if *block == index)
                {
                    self.close(&mut out);
                    self.open_reasoning(index, &mut out);
                }
                if let Some(OpenItem::Reasoning {
                    output_index,
                    item_id,
                    text: acc,
                    ..
                }) = &mut self.open
                {
                    acc.push_str(&text);
                    let (oi, id) = (*output_index, item_id.clone());
                    let seq = self.next_seq();
                    out.push(r::StreamEvent::ReasoningSummaryTextDelta(
                        r::SummaryDeltaEvent {
                            item_id: id,
                            output_index: oi,
                            summary_index: 0,
                            delta: text,
                            sequence_number: seq,
                            extra: Map::new(),
                        },
                    ));
                }
            }
            Event::ThinkingSignature { index, signature } => match &mut self.open {
                Some(OpenItem::Reasoning {
                    block,
                    signature: s,
                    ..
                }) if *block == index => *s = Some(signature),
                _ => d.push(
                    "thinking_signature_dropped",
                    format!("block[{index}]"),
                    "signature arrived outside its block",
                ),
            },
            Event::ToolCallStart { index, id, name } => {
                self.start(&mut out);
                self.close(&mut out);
                let output_index = self.output_index();
                let item_id = format!("fc_{output_index}");
                let call_id = openai_tool_id(&id);
                self.by_block.insert(index, output_index);
                let seq = self.next_seq();
                out.push(r::StreamEvent::OutputItemAdded(r::OutputItemEvent {
                    output_index,
                    item: r::Item::FunctionCall(r::FunctionCall {
                        call_id: call_id.clone(),
                        name: name.clone(),
                        arguments: String::new(),
                        id: Some(item_id.clone()),
                        status: Some(r::ItemStatus::InProgress),
                        extra: Map::new(),
                    }),
                    sequence_number: seq,
                    extra: Map::new(),
                }));
                self.open = Some(OpenItem::Call {
                    block: index,
                    output_index,
                    item_id,
                    call_id,
                    name,
                    args: String::new(),
                });
            }
            Event::ToolArgumentsDelta { index, fragment } => {
                if let Some(OpenItem::Call {
                    block,
                    output_index,
                    item_id,
                    args,
                    ..
                }) = &mut self.open
                    && *block == index
                {
                    args.push_str(&fragment);
                    let (oi, id) = (*output_index, item_id.clone());
                    let seq = self.next_seq();
                    out.push(r::StreamEvent::FunctionCallArgumentsDelta(
                        r::ItemDeltaEvent {
                            item_id: id,
                            output_index: oi,
                            delta: fragment,
                            sequence_number: seq,
                            extra: Map::new(),
                        },
                    ));
                }
            }
            Event::BlockEnd { index } => {
                if self.open_block() == Some(index) {
                    self.close(&mut out);
                }
            }
            Event::Usage(u) => self.usage.merge(u),
            Event::Stop(s) => self.stop = Some(s),
            Event::Error { message } => {
                let seq = self.next_seq();
                out.push(r::StreamEvent::Error(r::ErrorEvent {
                    code: Nullable::Value("server_error".into()),
                    message,
                    param: Nullable::Null,
                    sequence_number: seq,
                    extra: Map::new(),
                }));
            }
        }
        out
    }

    /// Closes the open item and emits `response.completed` (or
    /// `.incomplete`). Call once after the upstream stream ends.
    pub fn finish(&mut self) -> Vec<r::StreamEvent> {
        let mut out = Vec::new();
        if self.finished {
            return out;
        }
        self.finished = true;
        self.start(&mut out);
        self.close(&mut out);
        let stop = self.stop.clone().unwrap_or(StopReason::EndTurn);
        let resp = response_object(
            &self.id(),
            &self.model,
            self.created,
            self.output.clone(),
            Some(&stop),
            Some(self.usage),
        );
        let incomplete = resp.status == Some(r::ResponseStatus::Incomplete);
        let e = r::ResponseEvent {
            response: Box::new(resp),
            sequence_number: self.next_seq(),
            extra: Map::new(),
        };
        out.push(if incomplete {
            r::StreamEvent::Incomplete(e)
        } else {
            r::StreamEvent::Completed(e)
        });
        out
    }

    fn id(&self) -> String {
        if self.id.is_empty() {
            "resp_stream".into()
        } else {
            self.id.clone()
        }
    }

    fn next_seq(&mut self) -> u64 {
        let s = self.seq;
        self.seq += 1;
        s
    }

    fn output_index(&self) -> u32 {
        u32::try_from(self.output.len()).unwrap_or(u32::MAX)
    }

    fn open_block(&self) -> Option<u32> {
        match &self.open {
            Some(
                OpenItem::Text { block, .. }
                | OpenItem::Reasoning { block, .. }
                | OpenItem::Call { block, .. },
            ) => Some(*block),
            None => None,
        }
    }

    fn start(&mut self, out: &mut Vec<r::StreamEvent>) {
        if self.started {
            return;
        }
        self.started = true;
        let resp = response_object(
            &self.id(),
            &self.model,
            self.created,
            Vec::new(),
            None,
            None,
        );
        let s1 = self.next_seq();
        out.push(r::StreamEvent::Created(r::ResponseEvent {
            response: Box::new(resp.clone()),
            sequence_number: s1,
            extra: Map::new(),
        }));
        let s2 = self.next_seq();
        out.push(r::StreamEvent::InProgress(r::ResponseEvent {
            response: Box::new(resp),
            sequence_number: s2,
            extra: Map::new(),
        }));
    }

    fn open_text(&mut self, block: u32, out: &mut Vec<r::StreamEvent>) {
        let output_index = self.output_index();
        let item_id = format!("msg_{output_index}");
        let mut empty = output_message(item_id.clone(), String::new());
        empty.status = Some(r::ItemStatus::InProgress);
        if let r::MessageContent::Parts(p) = &mut empty.content {
            p.clear();
        }
        let s = self.next_seq();
        out.push(r::StreamEvent::OutputItemAdded(r::OutputItemEvent {
            output_index,
            item: r::Item::Message(empty),
            sequence_number: s,
            extra: Map::new(),
        }));
        let s = self.next_seq();
        out.push(r::StreamEvent::ContentPartAdded(r::ContentPartEvent {
            item_id: item_id.clone(),
            output_index,
            content_index: 0,
            part: r::ContentPart::OutputText {
                text: String::new(),
                annotations: Some(Vec::new()),
                logprobs: None,
                extra: Map::new(),
            },
            sequence_number: s,
            extra: Map::new(),
        }));
        self.by_block.insert(block, output_index);
        self.open = Some(OpenItem::Text {
            block,
            output_index,
            item_id,
            text: String::new(),
        });
    }

    fn open_reasoning(&mut self, block: u32, out: &mut Vec<r::StreamEvent>) {
        let output_index = self.output_index();
        let item_id = format!("rs_{output_index}");
        let s = self.next_seq();
        out.push(r::StreamEvent::OutputItemAdded(r::OutputItemEvent {
            output_index,
            item: r::Item::Reasoning(encode_reasoning(item_id.clone(), "", None)),
            sequence_number: s,
            extra: Map::new(),
        }));
        let s = self.next_seq();
        out.push(r::StreamEvent::ReasoningSummaryPartAdded(
            r::SummaryPartEvent {
                item_id: item_id.clone(),
                output_index,
                summary_index: 0,
                part: r::SummaryText {
                    kind: "summary_text".into(),
                    text: String::new(),
                    extra: Map::new(),
                },
                sequence_number: s,
                extra: Map::new(),
            },
        ));
        self.by_block.insert(block, output_index);
        self.open = Some(OpenItem::Reasoning {
            block,
            output_index,
            item_id,
            text: String::new(),
            signature: None,
        });
    }

    fn close(&mut self, out: &mut Vec<r::StreamEvent>) {
        let Some(item) = self.open.take() else { return };
        match item {
            OpenItem::Text {
                output_index,
                item_id,
                text,
                ..
            } => {
                let s = self.next_seq();
                out.push(r::StreamEvent::OutputTextDone(r::TextDoneEvent {
                    item_id: item_id.clone(),
                    output_index,
                    content_index: 0,
                    text: text.clone(),
                    sequence_number: s,
                    extra: Map::new(),
                }));
                let s = self.next_seq();
                out.push(r::StreamEvent::ContentPartDone(r::ContentPartEvent {
                    item_id: item_id.clone(),
                    output_index,
                    content_index: 0,
                    part: r::ContentPart::OutputText {
                        text: text.clone(),
                        annotations: Some(Vec::new()),
                        logprobs: None,
                        extra: Map::new(),
                    },
                    sequence_number: s,
                    extra: Map::new(),
                }));
                let item = r::Item::Message(output_message(item_id, text));
                self.done(output_index, item, out);
            }
            OpenItem::Reasoning {
                output_index,
                item_id,
                text,
                signature,
                ..
            } => {
                let s = self.next_seq();
                out.push(r::StreamEvent::ReasoningSummaryTextDone(
                    r::SummaryTextDoneEvent {
                        item_id: item_id.clone(),
                        output_index,
                        summary_index: 0,
                        text: text.clone(),
                        sequence_number: s,
                        extra: Map::new(),
                    },
                ));
                let s = self.next_seq();
                out.push(r::StreamEvent::ReasoningSummaryPartDone(
                    r::SummaryPartEvent {
                        item_id: item_id.clone(),
                        output_index,
                        summary_index: 0,
                        part: r::SummaryText {
                            kind: "summary_text".into(),
                            text: text.clone(),
                            extra: Map::new(),
                        },
                        sequence_number: s,
                        extra: Map::new(),
                    },
                ));
                let item = r::Item::Reasoning(encode_reasoning(item_id, &text, signature.as_ref()));
                self.done(output_index, item, out);
            }
            OpenItem::Call {
                output_index,
                item_id,
                call_id,
                name,
                args,
                ..
            } => {
                let s = self.next_seq();
                out.push(r::StreamEvent::FunctionCallArgumentsDone(
                    r::ArgumentsDoneEvent {
                        item_id: item_id.clone(),
                        output_index,
                        arguments: args.clone(),
                        sequence_number: s,
                        extra: Map::new(),
                    },
                ));
                let item = r::Item::FunctionCall(r::FunctionCall {
                    call_id,
                    name,
                    arguments: args,
                    id: Some(item_id),
                    status: Some(r::ItemStatus::Completed),
                    extra: Map::new(),
                });
                self.done(output_index, item, out);
            }
        }
    }

    fn done(&mut self, output_index: u32, item: r::Item, out: &mut Vec<r::StreamEvent>) {
        let s = self.next_seq();
        out.push(r::StreamEvent::OutputItemDone(r::OutputItemEvent {
            output_index,
            item: item.clone(),
            sequence_number: s,
            extra: Map::new(),
        }));
        self.output.push(item);
    }
}
