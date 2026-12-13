//! OpenAI Responses requests: decoding a client request into IR and encoding IR as an
//! upstream request.

use super::*;

// ---------------------------------------------------------------------------
// Request: Responses -> IR
// ---------------------------------------------------------------------------

/// Decodes a client request into IR. `target` is only used in errors.
///
/// # Errors
/// Fails for state held upstream (`previous_response_id`, `conversation`),
/// hosted tools and items, custom tools, and unknown items or parts.
pub fn decode_request(
    req: &r::ResponsesRequest,
    target: Protocol,
    d: &mut Diagnostics,
) -> Result<Request, Unconvertible> {
    let deny = |reason: String| Unconvertible::new(ME, target, reason);
    crate::convert::dropped::openai_responses(req, d);
    if req.previous_response_id.is_some() || req.conversation.is_some() {
        return Err(deny(
            "previous_response_id / conversation refer to history stored by OpenAI; resend the full input instead".into(),
        ));
    }
    let model = req
        .model
        .clone()
        .ok_or_else(|| deny("missing `model`".into()))?;

    let mut system: Vec<String> = req.instructions.iter().cloned().collect();
    let mut messages: Vec<Message> = Vec::new();
    let push = |messages: &mut Vec<Message>, role: Role, part: Part| match messages.last_mut() {
        Some(m) if m.role == role => m.content.push(part),
        _ => messages.push(Message {
            role,
            content: vec![part],
        }),
    };

    let items: Vec<r::InputItem> = match &req.input {
        None => Vec::new(),
        Some(r::Input::Text(t)) => vec![r::InputItem::Message(r::Message {
            kind: None,
            role: r::Role::User,
            content: r::MessageContent::Text(t.clone()),
            id: None,
            status: None,
            extra: Map::new(),
        })],
        Some(r::Input::Items(items)) => items.clone(),
    };

    for (i, item) in items.iter().enumerate() {
        let path = format!("input[{i}]");
        match item {
            r::InputItem::Message(m) | r::InputItem::Item(r::Item::Message(m)) => match &m.role {
                r::Role::System | r::Role::Developer => {
                    if !messages.is_empty() {
                        d.push(
                            "system_message_folded",
                            &path,
                            "moved to the top-level system instruction",
                        );
                    }
                    system.push(text_of(&m.content));
                }
                r::Role::User => {
                    for p in decode_content(&m.content, &path, target)? {
                        push(&mut messages, Role::User, p);
                    }
                }
                r::Role::Assistant => {
                    for p in decode_content(&m.content, &path, target)? {
                        push(&mut messages, Role::Assistant, p);
                    }
                }
                r::Role::Other(role) => {
                    return Err(deny(format!("unknown role `{role}` at {path}")));
                }
            },
            r::InputItem::Item(r::Item::FunctionCall(c)) => push(
                &mut messages,
                Role::Assistant,
                Part::ToolCall(ToolCall {
                    id: c.call_id.clone(),
                    name: c.name.clone(),
                    arguments: Arguments::Text(c.arguments.clone()),
                }),
            ),
            r::InputItem::Item(r::Item::FunctionCallOutput(o)) => {
                let call_id = o.call_id.as_ref().cloned().ok_or_else(|| {
                    deny(format!("function_call_output without call_id at {path}"))
                })?;
                let content = match &o.output {
                    r::ToolOutput::Text(t) => vec![Part::Text(t.clone())],
                    r::ToolOutput::Parts(p) => decode_parts(p, &path, target)?,
                };
                push(
                    &mut messages,
                    Role::User,
                    Part::ToolResult(ToolResult {
                        call_id,
                        content,
                        is_error: false,
                    }),
                );
            }
            r::InputItem::Item(r::Item::Reasoning(rs)) => {
                if let Some(part) = decode_reasoning(rs) {
                    push(&mut messages, Role::Assistant, part);
                }
            }
            r::InputItem::Item(r::Item::CustomToolCall(_) | r::Item::CustomToolCallOutput(_)) => {
                return Err(deny(format!(
                    "custom tool items at {path} have no equivalent in {}",
                    target.as_str()
                )));
            }
            r::InputItem::Item(r::Item::Other(v)) => {
                let kind = v.get("type").and_then(Value::as_str).unwrap_or("unknown");
                return Err(deny(format!("`{kind}` item at {path} runs only on OpenAI")));
            }
        }
    }

    let mut tools = Vec::new();
    for (i, t) in req.tools.iter().flatten().enumerate() {
        match t {
            r::Tool::Function(f) => {
                check_tool_name(&f.name, ME, target)?;
                tools.push(FunctionTool {
                    name: f.name.clone(),
                    description: f.description.as_ref().cloned(),
                    parameters: f.parameters.as_ref().cloned().unwrap_or_else(
                        || serde_json::json!({ "type": "object", "properties": {} }),
                    ),
                });
            }
            r::Tool::Custom(_) => {
                return Err(deny(format!(
                    "custom tool at tools[{i}] has no equivalent in {}",
                    target.as_str()
                )));
            }
            r::Tool::Other(v) => {
                let kind = v.get("type").and_then(Value::as_str).unwrap_or("unknown");
                return Err(deny(format!("hosted tool `{kind}` runs only on OpenAI")));
            }
        }
    }

    let tool_choice = match &req.tool_choice {
        None | Some(r::ToolChoice::Mode(ToolChoiceMode::Auto)) => ToolChoice::Auto,
        Some(r::ToolChoice::Mode(ToolChoiceMode::None)) => ToolChoice::None,
        Some(r::ToolChoice::Mode(ToolChoiceMode::Required)) => ToolChoice::Required,
        Some(r::ToolChoice::Object(r::ToolChoiceObject::Function { name, .. })) => {
            ToolChoice::Named(name.clone())
        }
        Some(_) => return Err(deny("unsupported tool_choice".into())),
    };

    let reasoning = match req.reasoning.as_ref().and_then(|x| x.effort.as_ref()) {
        None => Reasoning::Default,
        Some(ReasoningEffort::None) => Reasoning::Disabled,
        Some(ReasoningEffort::Minimal | ReasoningEffort::Low) => Reasoning::Effort(Effort::Low),
        Some(ReasoningEffort::Medium) => Reasoning::Effort(Effort::Medium),
        Some(ReasoningEffort::High) => Reasoning::Effort(Effort::High),
        Some(ReasoningEffort::Xhigh | ReasoningEffort::Max) => Reasoning::Effort(Effort::Max),
        Some(ReasoningEffort::Other(v)) => {
            d.push(
                "reasoning_effort_unknown",
                "reasoning.effort",
                format!("unknown effort `{v}`; using the model default"),
            );
            Reasoning::Default
        }
    };

    let output_format = match req.text.as_ref().and_then(|t| t.format.as_ref()) {
        None => OutputFormat::Text,
        Some(f) => match f.get("type").and_then(Value::as_str) {
            Some("text") | None => OutputFormat::Text,
            Some("json_object") => OutputFormat::JsonObject,
            Some("json_schema") => OutputFormat::JsonSchema {
                name: f
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("response")
                    .to_owned(),
                schema: f
                    .get("schema")
                    .cloned()
                    .unwrap_or_else(|| serde_json::json!({ "type": "object" })),
                strict: f.get("strict").and_then(Value::as_bool),
            },
            Some(other) => return Err(deny(format!("unsupported text.format `{other}`"))),
        },
    };

    if req.extra.contains_key("background") {
        return Err(deny("background mode runs only on OpenAI".into()));
    }

    Ok(Request {
        model,
        system,
        messages,
        tools,
        tool_choice,
        parallel_tool_calls: req.parallel_tool_calls,
        sampling: Sampling {
            temperature: req.temperature.clone(),
            top_p: req.top_p.clone(),
            top_k: None,
            stop: Vec::new(),
        },
        max_output_tokens: req.max_output_tokens,
        reasoning,
        output_format,
        stream: req.is_stream(),
        user: req.safety_identifier.clone().or_else(|| req.user.clone()),
    })
}

fn text_of(c: &r::MessageContent) -> String {
    match c {
        r::MessageContent::Text(t) => t.clone(),
        r::MessageContent::Parts(p) => p
            .iter()
            .filter_map(|p| match p {
                r::ContentPart::InputText { text, .. }
                | r::ContentPart::OutputText { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n"),
    }
}

fn decode_content(
    c: &r::MessageContent,
    path: &str,
    target: Protocol,
) -> Result<Vec<Part>, Unconvertible> {
    match c {
        r::MessageContent::Text(t) if t.is_empty() => Ok(Vec::new()),
        r::MessageContent::Text(t) => Ok(vec![Part::Text(t.clone())]),
        r::MessageContent::Parts(p) => decode_parts(p, path, target),
    }
}

fn decode_parts(
    parts: &[r::ContentPart],
    path: &str,
    target: Protocol,
) -> Result<Vec<Part>, Unconvertible> {
    let mut out = Vec::with_capacity(parts.len());
    for (i, p) in parts.iter().enumerate() {
        let deny = |what: &str| {
            Unconvertible::new(
                ME,
                target,
                format!("{what} at {path}.content[{i}] cannot be converted"),
            )
        };
        out.push(match p {
            r::ContentPart::InputText { text, .. } | r::ContentPart::OutputText { text, .. } => {
                Part::Text(text.clone())
            }
            r::ContentPart::Refusal { refusal, .. } => Part::Text(refusal.clone()),
            r::ContentPart::ReasoningText { text, .. } => Part::Thinking {
                text: text.clone(),
                signature: None,
            },
            r::ContentPart::InputImage {
                image_url, file_id, ..
            } => match (image_url.as_ref(), file_id.as_ref()) {
                (Some(u), _) => Part::Image(Media::Url(u.clone())),
                (None, Some(id)) => Part::Image(Media::FileId(Opaque {
                    vendor: Vendor::OpenAi,
                    data: id.clone(),
                })),
                (None, None) => return Err(deny("empty input_image")),
            },
            r::ContentPart::InputFile {
                file_data,
                file_id,
                file_url,
                ..
            } => match (file_data, file_id.as_ref(), file_url) {
                (Some(data), _, _) => Part::File(Media::Url(data.clone())),
                (None, Some(id), _) => Part::File(Media::FileId(Opaque {
                    vendor: Vendor::OpenAi,
                    data: id.clone(),
                })),
                (None, None, Some(u)) => Part::File(Media::Url(u.clone())),
                (None, None, None) => return Err(deny("empty input_file")),
            },
            r::ContentPart::Other(_) => return Err(deny("unknown content part")),
        });
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Request: IR -> Responses
// ---------------------------------------------------------------------------

/// Encodes an IR request for an OpenAI Responses upstream. The request is
/// stateless: `store` is false and the full history is sent.
///
/// # Errors
/// Fails for another vendor's file ids.
pub fn encode_request(
    ir: &Request,
    upstream_model: &str,
    source: Protocol,
    d: &mut Diagnostics,
) -> Result<r::ResponsesRequest, Unconvertible> {
    // Every target rejects unanswered tool calls and orphaned results.
    let mut ir = ir.clone();
    ir.normalize_tool_pairing(d);
    let ir = &ir;

    let deny = |reason: String| Unconvertible::new(source, ME, reason);
    let mut input: Vec<r::InputItem> = Vec::new();
    let mut reasoning_seq = 0usize;
    for (mi, m) in ir.messages.iter().enumerate() {
        let mut parts: Vec<r::ContentPart> = Vec::new();
        let flush = |parts: &mut Vec<r::ContentPart>, input: &mut Vec<r::InputItem>| {
            if !parts.is_empty() {
                input.push(r::InputItem::Message(message(
                    m.role,
                    std::mem::take(parts),
                )));
            }
        };
        for (pi, p) in m.content.iter().enumerate() {
            let path = format!("messages[{mi}].content[{pi}]");
            match p {
                Part::Text(t) if !t.is_empty() => parts.push(match m.role {
                    Role::User => r::ContentPart::InputText {
                        text: t.clone(),
                        extra: Map::new(),
                    },
                    Role::Assistant => r::ContentPart::OutputText {
                        text: t.clone(),
                        annotations: Some(Vec::new()),
                        logprobs: None,
                        extra: Map::new(),
                    },
                }),
                Part::Text(_) => {}
                Part::Image(media) => parts.push(encode_image(media, &path).map_err(&deny)?),
                Part::File(media) => parts.push(encode_file(media, &path).map_err(&deny)?),
                Part::ToolCall(c) => {
                    flush(&mut parts, &mut input);
                    input.push(r::InputItem::Item(r::Item::FunctionCall(r::FunctionCall {
                        call_id: openai_tool_id(&c.id),
                        name: c.name.clone(),
                        arguments: c.arguments.to_text(),
                        id: None,
                        status: None,
                        extra: Map::new(),
                    })));
                }
                Part::ToolResult(res) => {
                    flush(&mut parts, &mut input);
                    let mut out_parts = Vec::new();
                    for (ci, c) in res.content.iter().enumerate() {
                        let cpath = format!("{path}.content[{ci}]");
                        match c {
                            Part::Text(t) => out_parts.push(r::ContentPart::InputText {
                                text: t.clone(),
                                extra: Map::new(),
                            }),
                            Part::Image(media) => {
                                out_parts.push(encode_image(media, &cpath).map_err(&deny)?)
                            }
                            _ => d.push("part_dropped", cpath, "not valid in a tool result"),
                        }
                    }
                    let output = match out_parts.as_slice() {
                        [] => r::ToolOutput::Text(String::new()),
                        [r::ContentPart::InputText { text, .. }] => {
                            r::ToolOutput::Text(text.clone())
                        }
                        _ => r::ToolOutput::Parts(out_parts),
                    };
                    if res.is_error {
                        d.push(
                            "tool_error_flag_dropped",
                            &path,
                            "Responses has no is_error flag on tool output",
                        );
                    }
                    input.push(r::InputItem::Item(r::Item::FunctionCallOutput(
                        r::FunctionCallOutput {
                            call_id: Nullable::Value(openai_tool_id(&res.call_id)),
                            output,
                            id: Nullable::Absent,
                            status: Nullable::Absent,
                            extra: Map::new(),
                        },
                    )));
                }
                Part::Thinking { text, signature } => {
                    flush(&mut parts, &mut input);
                    reasoning_seq += 1;
                    input.push(r::InputItem::Item(r::Item::Reasoning(encode_reasoning(
                        format!("rs_{reasoning_seq}"),
                        text,
                        signature.as_ref(),
                    ))));
                }
                Part::RedactedThinking(o) => {
                    flush(&mut parts, &mut input);
                    reasoning_seq += 1;
                    input.push(r::InputItem::Item(r::Item::Reasoning(encode_reasoning(
                        format!("rs_{reasoning_seq}"),
                        "",
                        Some(o),
                    ))));
                }
            }
        }
        flush(&mut parts, &mut input);
    }

    let tools: Vec<r::Tool> = ir
        .tools
        .iter()
        .map(|t| {
            r::Tool::Function(r::FunctionTool {
                name: t.name.clone(),
                description: t.description.clone().into(),
                parameters: Nullable::Value(t.parameters.clone()),
                strict: Nullable::Value(false),
                extra: Map::new(),
            })
        })
        .collect();
    let tool_choice = match (&ir.tool_choice, tools.is_empty()) {
        (ToolChoice::Auto, _) | (_, true) => None,
        (ToolChoice::None, _) => Some(r::ToolChoice::Mode(ToolChoiceMode::None)),
        (ToolChoice::Required, _) => Some(r::ToolChoice::Mode(ToolChoiceMode::Required)),
        (ToolChoice::Named(n), _) => Some(r::ToolChoice::Object(r::ToolChoiceObject::Function {
            name: n.clone(),
            extra: Map::new(),
        })),
    };

    let effort = match ir.reasoning {
        Reasoning::Default => None,
        Reasoning::Disabled => Some(ReasoningEffort::None),
        Reasoning::Effort(e) => Some(effort_to(e)),
        Reasoning::Budget(b) => {
            let e = Effort::from_budget(b);
            d.push(
                "reasoning_budget_to_effort",
                "reasoning",
                format!("budget {b} mapped to effort {}", effort_to(e)),
            );
            Some(effort_to(e))
        }
    };
    let has_reasoning_history = input
        .iter()
        .any(|i| matches!(i, r::InputItem::Item(r::Item::Reasoning(_))));
    let reasoning = effort.map(|e| r::Reasoning {
        effort: Nullable::Value(e),
        summary: Nullable::Value(r::ReasoningSummary::Auto),
        extra: Map::new(),
    });

    let format = match &ir.output_format {
        OutputFormat::Text => None,
        OutputFormat::JsonObject => Some(serde_json::json!({ "type": "json_object" })),
        OutputFormat::JsonSchema {
            name,
            schema,
            strict,
        } => {
            let mut f =
                serde_json::json!({ "type": "json_schema", "name": name, "schema": schema });
            if let Some(s) = strict {
                f["strict"] = Value::Bool(*s);
            }
            Some(f)
        }
    };
    if !ir.sampling.stop.is_empty() {
        d.push(
            "stop_sequences_dropped",
            "stop",
            "Responses has no stop sequences",
        );
    }
    if ir.sampling.top_k.is_some() {
        d.push("top_k_dropped", "top_k", "Responses has no top_k");
    }

    let mut extra = Map::new();
    // Stateless: replayed reasoning only resumes if its ciphertext is
    // returned, which `store: false` requires asking for explicitly.
    if has_reasoning_history || reasoning.is_some() {
        extra.insert(
            "include".into(),
            serde_json::json!(["reasoning.encrypted_content"]),
        );
    }

    Ok(r::ResponsesRequest {
        model: Some(upstream_model.to_owned()),
        input: Some(r::Input::Items(input)),
        instructions: (!ir.system.is_empty()).then(|| ir.system.join("\n\n")),
        stream: ir.stream.then_some(true),
        stream_options: None,
        max_output_tokens: ir.max_output_tokens,
        temperature: ir.sampling.temperature.clone(),
        top_p: ir.sampling.top_p.clone(),
        tools: (!tools.is_empty()).then_some(tools),
        tool_choice,
        parallel_tool_calls: ir.parallel_tool_calls.filter(|_| !ir.tools.is_empty()),
        reasoning,
        text: format.map(|f| r::TextConfig {
            format: Some(f),
            verbosity: Nullable::Absent,
            extra: Map::new(),
        }),
        previous_response_id: None,
        conversation: None,
        // The gateway owns the history; nothing is left on OpenAI's side.
        store: Some(false),
        service_tier: None,
        prompt_cache_key: None,
        safety_identifier: ir.user.clone(),
        user: None,
        metadata: None,
        extra,
    })
}

fn message(role: Role, parts: Vec<r::ContentPart>) -> r::Message {
    r::Message {
        kind: Some("message".into()),
        role: match role {
            Role::User => r::Role::User,
            Role::Assistant => r::Role::Assistant,
        },
        content: r::MessageContent::Parts(parts),
        id: None,
        status: None,
        extra: Map::new(),
    }
}

fn encode_image(m: &Media, path: &str) -> Result<r::ContentPart, String> {
    let (image_url, file_id) = match m {
        Media::Url(u) => (Nullable::Value(u.clone()), Nullable::Absent),
        Media::Base64 { media_type, data } => (
            Nullable::Value(data_url(media_type, data)),
            Nullable::Absent,
        ),
        Media::FileId(Opaque {
            vendor: Vendor::OpenAi,
            data,
        }) => (Nullable::Absent, Nullable::Value(data.clone())),
        Media::FileId(_) => {
            return Err(format!(
                "file id at {path} belongs to another vendor's file store"
            ));
        }
    };
    Ok(r::ContentPart::InputImage {
        image_url,
        file_id,
        detail: Some(ImageDetail::Auto),
        extra: Map::new(),
    })
}

fn encode_file(m: &Media, path: &str) -> Result<r::ContentPart, String> {
    let mut part = (None, Nullable::Absent, None);
    match m {
        Media::Base64 { media_type, data } => part.0 = Some(data_url(media_type, data)),
        Media::Url(u) if u.starts_with("data:") => part.0 = Some(u.clone()),
        Media::Url(u) => part.2 = Some(u.clone()),
        Media::FileId(Opaque {
            vendor: Vendor::OpenAi,
            data,
        }) => part.1 = Nullable::Value(data.clone()),
        Media::FileId(_) => {
            return Err(format!(
                "file id at {path} belongs to another vendor's file store"
            ));
        }
    }
    Ok(r::ContentPart::InputFile {
        file_data: part.0,
        file_id: part.1,
        file_url: part.2,
        filename: None,
        extra: Map::new(),
    })
}

fn effort_to(e: Effort) -> ReasoningEffort {
    match e {
        Effort::Low => ReasoningEffort::Low,
        Effort::Medium => ReasoningEffort::Medium,
        Effort::High => ReasoningEffort::High,
        Effort::Max => ReasoningEffort::Xhigh,
    }
}
