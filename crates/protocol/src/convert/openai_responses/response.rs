//! OpenAI Responses responses: complete (non-streaming) bodies, decoded into IR and
//! encoded for the client.

use super::*;

// ---------------------------------------------------------------------------
// Response
// ---------------------------------------------------------------------------

/// Decodes an upstream Responses response into IR.
pub fn decode_response(resp: &r::Response, d: &mut Diagnostics) -> Response {
    let mut content = Vec::new();
    for (i, item) in resp.output.iter().enumerate() {
        match item {
            r::Item::Message(m) => {
                if let r::MessageContent::Parts(parts) = &m.content {
                    for p in parts {
                        match p {
                            r::ContentPart::OutputText { text, .. } => {
                                content.push(Part::Text(text.clone()))
                            }
                            r::ContentPart::Refusal { refusal, .. } => {
                                content.push(Part::Text(refusal.clone()))
                            }
                            _ => {}
                        }
                    }
                } else if let r::MessageContent::Text(t) = &m.content {
                    content.push(Part::Text(t.clone()));
                }
            }
            r::Item::FunctionCall(c) => content.push(Part::ToolCall(ToolCall {
                id: c.call_id.clone(),
                name: c.name.clone(),
                arguments: Arguments::Text(c.arguments.clone()),
            })),
            r::Item::Reasoning(rs) => content.extend(decode_reasoning(rs)),
            _ => d.push(
                "response_item_dropped",
                format!("output[{i}]"),
                "item type has no portable form",
            ),
        }
    }
    let has_calls = content.iter().any(|p| matches!(p, Part::ToolCall(_)));
    Response {
        id: resp.id.clone(),
        model: resp.model.clone(),
        content,
        stop: stop_from(resp, has_calls),
        usage: resp
            .usage
            .as_ref()
            .map(|u| usage_from(u, resp.service_tier.as_ref()))
            .unwrap_or_default(),
    }
}

pub(super) fn stop_from(resp: &r::Response, has_calls: bool) -> StopReason {
    match resp.status {
        Some(r::ResponseStatus::Incomplete) => match resp
            .incomplete_details
            .as_ref()
            .and_then(|x| x.reason.as_ref())
        {
            Some(r::IncompleteReason::ContentFilter) => StopReason::ContentFilter,
            Some(r::IncompleteReason::MaxOutputTokens) | None => StopReason::MaxTokens,
            Some(other) => StopReason::Other(other.as_str().to_owned()),
        },
        Some(r::ResponseStatus::Failed) => StopReason::Other("failed".into()),
        _ if has_calls => StopReason::ToolUse,
        _ => StopReason::EndTurn,
    }
}

/// `service_tier` sits next to `usage` on the response.
pub(super) fn usage_from(u: &r::Usage, service_tier: Option<&r::ServiceTier>) -> Usage {
    let cached = u
        .input_tokens_details
        .as_ref()
        .map_or(0, |x| x.cached_tokens);
    let written = u
        .input_tokens_details
        .as_ref()
        .and_then(|x| x.cache_write_tokens)
        .unwrap_or(0);
    let written_long = u
        .input_tokens_details
        .as_ref()
        .and_then(|x| x.cache_write_tokens_details.as_ref())
        .map_or(0, |x| x.ttl_12h_tokens)
        .min(written);
    let reasoning = u
        .output_tokens_details
        .as_ref()
        .map_or(0, |x| x.reasoning_tokens);
    Usage {
        input: u.input_tokens.saturating_sub(cached + written),
        cache_read: cached,
        cache_write: written,
        cache_write_long: written_long,
        output: u.output_tokens.saturating_sub(reasoning),
        reasoning,
        speed_tier: SpeedTier {
            service_tier: service_tier.and_then(|t| ServiceTier::from_wire(t.as_str())),
            fast: None,
        },
        ..Usage::default()
    }
}

fn usage_to(u: &Usage) -> r::Usage {
    r::Usage {
        input_tokens: u.total_input(),
        output_tokens: u.total_output(),
        total_tokens: u.total_input() + u.total_output(),
        input_tokens_details: Some(r::InputTokensDetails {
            cached_tokens: u.cache_read,
            cache_write_tokens: Some(u.cache_write),
            cache_write_tokens_details: None,
            extra: Map::new(),
        }),
        output_tokens_details: Some(r::OutputTokensDetails {
            reasoning_tokens: u.reasoning,
            extra: Map::new(),
        }),
        extra: Map::new(),
    }
}

/// Encodes an IR response for a Responses client.
pub fn encode_response(
    ir: &Response,
    client_model: &str,
    created: i64,
    _d: &mut Diagnostics,
) -> r::Response {
    let mut b = OutputBuilder::default();
    for p in &ir.content {
        match p {
            Part::Text(t) => b.text(t),
            Part::Thinking { text, signature } => b.reasoning(text, signature.as_ref()),
            Part::RedactedThinking(o) => b.reasoning("", Some(o)),
            Part::ToolCall(c) => b.call(c),
            _ => {}
        }
    }
    response_object(
        &response_id(&ir.id),
        client_model,
        created,
        b.finish(),
        Some(&ir.stop),
        Some(ir.usage),
    )
}

/// Builds the `output` array: consecutive text merges into one message.
#[derive(Default)]
struct OutputBuilder {
    items: Vec<r::Item>,
    text: Option<String>,
    seq: usize,
}

impl OutputBuilder {
    fn text(&mut self, t: &str) {
        self.text.get_or_insert_with(String::new).push_str(t);
    }

    fn reasoning(&mut self, text: &str, sig: Option<&Opaque>) {
        self.flush();
        self.seq += 1;
        self.items.push(r::Item::Reasoning(encode_reasoning(
            format!("rs_{}", self.seq),
            text,
            sig,
        )));
    }

    fn call(&mut self, c: &ToolCall) {
        self.flush();
        self.seq += 1;
        self.items.push(r::Item::FunctionCall(r::FunctionCall {
            call_id: openai_tool_id(&c.id),
            name: c.name.clone(),
            arguments: c.arguments.to_text(),
            id: Some(format!("fc_{}", self.seq)),
            status: Some(r::ItemStatus::Completed),
            extra: Map::new(),
        }));
    }

    fn flush(&mut self) {
        if let Some(t) = self.text.take() {
            self.seq += 1;
            self.items.push(r::Item::Message(output_message(
                format!("msg_{}", self.seq),
                t,
            )));
        }
    }

    fn finish(mut self) -> Vec<r::Item> {
        self.flush();
        self.items
    }
}

pub(super) fn output_message(id: String, text: String) -> r::Message {
    r::Message {
        kind: Some("message".into()),
        role: r::Role::Assistant,
        content: r::MessageContent::Parts(vec![r::ContentPart::OutputText {
            text,
            annotations: Some(Vec::new()),
            logprobs: None,
            extra: Map::new(),
        }]),
        id: Some(id),
        status: Some(r::ItemStatus::Completed),
        extra: Map::new(),
    }
}

pub(super) fn response_id(id: &str) -> String {
    if id.starts_with("resp_") {
        id.to_owned()
    } else {
        format!("resp_{id}")
    }
}

pub(super) fn response_object(
    id: &str,
    model: &str,
    created: i64,
    output: Vec<r::Item>,
    stop: Option<&StopReason>,
    usage: Option<Usage>,
) -> r::Response {
    let (status, incomplete) = match stop {
        None => (r::ResponseStatus::InProgress, Nullable::Null),
        Some(StopReason::MaxTokens) => (
            r::ResponseStatus::Incomplete,
            Nullable::Value(r::IncompleteDetails {
                reason: Some(r::IncompleteReason::MaxOutputTokens),
                extra: Map::new(),
            }),
        ),
        Some(StopReason::ContentFilter) => (
            r::ResponseStatus::Incomplete,
            Nullable::Value(r::IncompleteDetails {
                reason: Some(r::IncompleteReason::ContentFilter),
                extra: Map::new(),
            }),
        ),
        Some(_) => (r::ResponseStatus::Completed, Nullable::Null),
    };
    r::Response {
        id: id.to_owned(),
        object: "response".into(),
        created_at: serde_json::Number::from(created),
        status: Some(status),
        model: model.to_owned(),
        output,
        usage: usage.map_or(Nullable::Null, |u| Nullable::Value(usage_to(&u))),
        error: Nullable::Null,
        incomplete_details: incomplete,
        previous_response_id: Nullable::Null,
        service_tier: Nullable::Absent,
        instructions: Nullable::Null,
        max_output_tokens: Nullable::Absent,
        temperature: Nullable::Absent,
        top_p: Nullable::Absent,
        tools: None,
        tool_choice: None,
        parallel_tool_calls: None,
        reasoning: Nullable::Absent,
        text: None,
        extra: Map::new(),
    }
}
