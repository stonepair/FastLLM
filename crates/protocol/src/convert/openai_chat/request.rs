//! OpenAI Chat requests: decoding a client request into IR and encoding IR as an
//! upstream request.

use super::*;

// ---------------------------------------------------------------------------
// Request: OpenAI Chat -> IR
// ---------------------------------------------------------------------------

/// Decodes a client request into IR. `target` is only used in errors.
///
/// # Errors
/// Fails for content that has no portable form (audio, custom tools,
/// several choices, unknown roles or parts).
pub fn decode_request(
    req: &o::ChatCompletionRequest,
    target: Protocol,
    d: &mut Diagnostics,
) -> Result<Request, Unconvertible> {
    let deny = |reason: String| Unconvertible::new(ME, target, reason);
    crate::convert::dropped::openai_chat(req, d);
    if req.n.is_some_and(|n| n > 1) {
        return Err(deny(
            "n > 1 is only supported when the upstream speaks OpenAI Chat".into(),
        ));
    }

    let mut system = Vec::new();
    let mut messages: Vec<Message> = Vec::new();
    for (mi, m) in req.messages.iter().enumerate() {
        let path = format!("messages[{mi}]");
        match m {
            o::Message::System(s) | o::Message::Developer(s) => {
                if !messages.is_empty() {
                    d.push(
                        "system_message_folded",
                        &path,
                        "moved to the top-level system instruction",
                    );
                }
                system.push(s.content.text());
            }
            o::Message::User(u) => messages.push(Message {
                role: Role::User,
                content: decode_content(&u.content, &path, target)?,
            }),
            o::Message::Assistant(a) => {
                let mut content = Vec::new();
                if let Some(r) = a.reasoning_content.as_ref().filter(|r| !r.is_empty()) {
                    content.push(Part::Thinking {
                        text: r.clone(),
                        signature: None,
                    });
                }
                if let Some(c) = a.content.as_ref() {
                    content.extend(decode_content(c, &path, target)?);
                }
                for (ti, tc) in a.tool_calls.as_ref().into_iter().flatten().enumerate() {
                    match tc {
                        o::ToolCall::Function { id, function, .. } => {
                            content.push(Part::ToolCall(ToolCall {
                                id: id.clone(),
                                name: function.name.clone(),
                                arguments: Arguments::Text(function.arguments.clone()),
                            }))
                        }
                        _ => {
                            return Err(deny(format!(
                                "unsupported tool call type at {path}.tool_calls[{ti}]"
                            )));
                        }
                    }
                }
                if a.function_call.as_ref().is_some() {
                    return Err(deny(format!(
                        "deprecated function_call at {path}; use tool_calls"
                    )));
                }
                messages.push(Message {
                    role: Role::Assistant,
                    content,
                });
            }
            o::Message::Tool(t) => {
                let result = Part::ToolResult(ToolResult {
                    call_id: t.tool_call_id.clone(),
                    content: decode_content(&t.content, &path, target)?,
                    is_error: false,
                });
                // Consecutive tool messages answer one assistant turn: group
                // them into a single user turn.
                match messages.last_mut() {
                    Some(Message {
                        role: Role::User,
                        content,
                    }) if content.iter().all(|p| matches!(p, Part::ToolResult(_))) => {
                        content.push(result);
                    }
                    _ => messages.push(Message {
                        role: Role::User,
                        content: vec![result],
                    }),
                }
            }
            o::Message::Function(_) => {
                return Err(deny(format!(
                    "deprecated function message at {path}; use tool messages"
                )));
            }
            o::Message::Other(_) => return Err(deny(format!("unknown role at {path}"))),
        }
    }

    let mut tools = Vec::new();
    for (i, t) in req.tools.iter().flatten().enumerate() {
        match t {
            o::Tool::Function { function, .. } => {
                check_tool_name(&function.name, ME, target)?;
                tools.push(FunctionTool {
                    name: function.name.clone(),
                    description: function.description.clone(),
                    parameters: function.parameters.clone().unwrap_or_else(
                        || serde_json::json!({ "type": "object", "properties": {} }),
                    ),
                });
            }
            _ => {
                return Err(deny(format!(
                    "unsupported tool type at tools[{i}]; only function tools convert"
                )));
            }
        }
    }

    let tool_choice = match &req.tool_choice {
        None => ToolChoice::Auto,
        Some(o::ToolChoice::Mode(o::ToolChoiceMode::Auto)) => ToolChoice::Auto,
        Some(o::ToolChoice::Mode(o::ToolChoiceMode::None)) => ToolChoice::None,
        Some(o::ToolChoice::Mode(o::ToolChoiceMode::Required)) => ToolChoice::Required,
        Some(o::ToolChoice::Object(o::ToolChoiceObject::Function { function, .. })) => {
            ToolChoice::Named(function.name.clone())
        }
        Some(_) => return Err(deny("unsupported tool_choice".into())),
    };

    let reasoning = match &req.reasoning_effort {
        None => Reasoning::Default,
        Some(o::ReasoningEffort::None) => Reasoning::Disabled,
        Some(o::ReasoningEffort::Minimal | o::ReasoningEffort::Low) => {
            Reasoning::Effort(Effort::Low)
        }
        Some(o::ReasoningEffort::Medium) => Reasoning::Effort(Effort::Medium),
        Some(o::ReasoningEffort::High) => Reasoning::Effort(Effort::High),
        Some(o::ReasoningEffort::Xhigh | o::ReasoningEffort::Max) => Reasoning::Effort(Effort::Max),
        Some(o::ReasoningEffort::Other(v)) => {
            d.push(
                "reasoning_effort_unknown",
                "reasoning_effort",
                format!("unknown effort `{v}`; using the model default"),
            );
            Reasoning::Default
        }
    };

    let output_format = match &req.response_format {
        None | Some(o::ResponseFormat::Text { .. }) => OutputFormat::Text,
        Some(o::ResponseFormat::JsonObject { .. }) => OutputFormat::JsonObject,
        Some(o::ResponseFormat::JsonSchema { json_schema, .. }) => OutputFormat::JsonSchema {
            name: json_schema.name.clone(),
            schema: json_schema
                .schema
                .clone()
                .unwrap_or_else(|| serde_json::json!({ "type": "object" })),
            strict: json_schema.strict,
        },
        Some(o::ResponseFormat::Other(_)) => {
            return Err(deny("unsupported response_format".into()));
        }
    };

    for key in ["audio", "modalities", "web_search_options", "prediction"] {
        if req.extra.contains_key(key) {
            return Err(deny(format!(
                "`{key}` has no equivalent in {}",
                target.as_str()
            )));
        }
    }

    Ok(Request {
        model: req.model.clone(),
        system,
        messages,
        tools,
        tool_choice,
        parallel_tool_calls: req.parallel_tool_calls,
        sampling: Sampling {
            temperature: req.temperature.clone(),
            top_p: req.top_p.clone(),
            top_k: None,
            stop: match &req.stop {
                None => Vec::new(),
                Some(o::Stop::One(s)) => vec![s.clone()],
                Some(o::Stop::Many(v)) => v.clone(),
            },
        },
        max_output_tokens: req.output_token_limit(),
        reasoning,
        output_format,
        stream: req.is_stream(),
        user: req.user.clone(),
    })
}

fn decode_content(
    c: &o::Content,
    path: &str,
    target: Protocol,
) -> Result<Vec<Part>, Unconvertible> {
    let parts = match c {
        o::Content::Text(t) => {
            return Ok(if t.is_empty() {
                Vec::new()
            } else {
                vec![Part::Text(t.clone())]
            });
        }
        o::Content::Parts(p) => p,
    };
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
            o::ContentPart::Text { text, .. } => Part::Text(text.clone()),
            o::ContentPart::ImageUrl { image_url, .. } => {
                Part::Image(Media::Url(image_url.url.clone()))
            }
            o::ContentPart::File { file, .. } => match (&file.file_data, &file.file_id) {
                (Some(data), _) => Part::File(Media::Url(data.clone())),
                (None, Some(id)) => Part::File(Media::FileId(Opaque {
                    vendor: Vendor::OpenAi,
                    data: id.clone(),
                })),
                (None, None) => return Err(deny("empty file part")),
            },
            o::ContentPart::Refusal { refusal, .. } => Part::Text(refusal.clone()),
            o::ContentPart::InputAudio { .. } => return Err(deny("audio input")),
            o::ContentPart::Other(_) => return Err(deny("unknown content part")),
        });
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Request: IR -> OpenAI Chat
// ---------------------------------------------------------------------------

/// Encodes an IR request for an OpenAI-compatible upstream.
///
/// # Errors
/// Fails for content Chat Completions cannot accept (e.g. another vendor's
/// file ids).
pub fn encode_request(
    ir: &Request,
    upstream_model: &str,
    source: Protocol,
    d: &mut Diagnostics,
) -> Result<o::ChatCompletionRequest, Unconvertible> {
    // Every target rejects unanswered tool calls and orphaned results.
    let mut ir = ir.clone();
    ir.normalize_tool_pairing(d);
    let ir = &ir;

    let deny = |reason: String| Unconvertible::new(source, ME, reason);
    let mut messages = Vec::new();
    if !ir.system.is_empty() {
        messages.push(o::Message::System(o::SystemMessage {
            content: o::Content::Text(ir.system.join("\n\n")),
            name: None,
            extra: Map::new(),
        }));
    }

    for (mi, m) in ir.messages.iter().enumerate() {
        let path = format!("messages[{mi}]");
        match m.role {
            Role::User => {
                // Tool results become separate `tool` messages, which must
                // come before any other user content of the same turn.
                let mut parts = Vec::new();
                for (pi, p) in m.content.iter().enumerate() {
                    let ppath = format!("{path}.content[{pi}]");
                    match p {
                        Part::ToolResult(r) => messages.push(o::Message::Tool(o::ToolMessage {
                            content: encode_parts(&r.content, &ppath, d).map_err(&deny)?,
                            tool_call_id: openai_tool_id(&r.call_id),
                            extra: Map::new(),
                        })),
                        Part::Thinking { .. } | Part::RedactedThinking(_) | Part::ToolCall(_) => {
                            d.push("part_dropped", &ppath, "not valid in a user turn");
                        }
                        other => parts.push(other.clone()),
                    }
                }
                if !parts.is_empty() {
                    messages.push(o::Message::User(o::UserMessage {
                        content: encode_parts(&parts, &path, d).map_err(&deny)?,
                        name: None,
                        extra: Map::new(),
                    }));
                }
            }
            Role::Assistant => {
                let mut text = String::new();
                let mut reasoning = String::new();
                let mut calls = Vec::new();
                for (pi, p) in m.content.iter().enumerate() {
                    let ppath = format!("{path}.content[{pi}]");
                    match p {
                        Part::Text(t) => text.push_str(t),
                        Part::Thinking { text: t, signature } => {
                            if signature.is_some() {
                                d.push(
                                    "thinking_signature_dropped",
                                    &ppath,
                                    "Chat Completions cannot carry reasoning signatures",
                                );
                            }
                            reasoning.push_str(t);
                        }
                        Part::RedactedThinking(_) => d.push(
                            "thinking_signature_dropped",
                            &ppath,
                            "encrypted reasoning was dropped",
                        ),
                        Part::ToolCall(c) => calls.push(o::ToolCall::Function {
                            id: openai_tool_id(&c.id),
                            function: o::FunctionCall {
                                name: c.name.clone(),
                                arguments: c.arguments.to_text(),
                                extra: Map::new(),
                            },
                            extra: Map::new(),
                        }),
                        _ => d.push("part_dropped", &ppath, "not valid in an assistant turn"),
                    }
                }
                messages.push(o::Message::Assistant(o::AssistantMessage {
                    content: if text.is_empty() && !calls.is_empty() {
                        Nullable::Null
                    } else {
                        Nullable::Value(o::Content::Text(text))
                    },
                    refusal: Nullable::Absent,
                    name: None,
                    tool_calls: if calls.is_empty() {
                        Nullable::Absent
                    } else {
                        Nullable::Value(calls)
                    },
                    function_call: Nullable::Absent,
                    // De-facto field of DeepSeek, Qwen, vLLM; ignored by OpenAI.
                    reasoning_content: if reasoning.is_empty() {
                        Nullable::Absent
                    } else {
                        Nullable::Value(reasoning)
                    },
                    extra: Map::new(),
                }));
            }
        }
    }

    let tools: Vec<o::Tool> = ir
        .tools
        .iter()
        .map(|t| o::Tool::Function {
            function: o::FunctionDefinition {
                name: t.name.clone(),
                description: t.description.clone(),
                parameters: Some(t.parameters.clone()),
                strict: None,
                extra: Map::new(),
            },
            extra: Map::new(),
        })
        .collect();

    let tool_choice = match (&ir.tool_choice, tools.is_empty()) {
        (ToolChoice::Auto, _) => None,
        (ToolChoice::None, _) => Some(o::ToolChoice::Mode(o::ToolChoiceMode::None)),
        (ToolChoice::Required, false) => Some(o::ToolChoice::Mode(o::ToolChoiceMode::Required)),
        (ToolChoice::Named(n), false) => {
            Some(o::ToolChoice::Object(o::ToolChoiceObject::Function {
                function: o::NamedTool {
                    name: n.clone(),
                    extra: Map::new(),
                },
                extra: Map::new(),
            }))
        }
        (_, true) => None,
    };

    let reasoning_effort = match ir.reasoning {
        Reasoning::Default => None,
        Reasoning::Disabled => Some(o::ReasoningEffort::None),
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

    let response_format = match &ir.output_format {
        OutputFormat::Text => None,
        OutputFormat::JsonObject => Some(o::ResponseFormat::JsonObject { extra: Map::new() }),
        OutputFormat::JsonSchema {
            name,
            schema,
            strict,
        } => Some(o::ResponseFormat::JsonSchema {
            json_schema: o::JsonSchemaFormat {
                name: name.clone(),
                description: None,
                schema: Some(schema.clone()),
                strict: *strict,
                extra: Map::new(),
            },
            extra: Map::new(),
        }),
    };

    if ir.sampling.top_k.is_some() {
        d.push("top_k_dropped", "top_k", "Chat Completions has no top_k");
    }

    Ok(o::ChatCompletionRequest {
        model: upstream_model.to_owned(),
        messages,
        stream: ir.stream.then_some(true),
        // Without it the upstream sends no usage and the stream cannot be billed.
        stream_options: ir.stream.then(|| o::StreamOptions {
            include_usage: Some(true),
            extra: Map::new(),
        }),
        // `max_tokens` is the field every compatible upstream accepts.
        max_tokens: ir.max_output_tokens,
        max_completion_tokens: None,
        temperature: ir.sampling.temperature.clone(),
        top_p: ir.sampling.top_p.clone(),
        stop: match ir.sampling.stop.as_slice() {
            [] => None,
            [one] => Some(o::Stop::One(one.clone())),
            many => Some(o::Stop::Many(many.to_vec())),
        },
        n: None,
        tools: (!tools.is_empty()).then_some(tools),
        tool_choice,
        parallel_tool_calls: ir.parallel_tool_calls.filter(|_| !ir.tools.is_empty()),
        response_format,
        reasoning_effort,
        service_tier: None,
        user: ir.user.clone(),
        extra: Map::new(),
    })
}

fn effort_to(e: Effort) -> o::ReasoningEffort {
    match e {
        Effort::Low => o::ReasoningEffort::Low,
        Effort::Medium => o::ReasoningEffort::Medium,
        Effort::High => o::ReasoningEffort::High,
        Effort::Max => o::ReasoningEffort::Xhigh,
    }
}

/// Text-only content stays a plain string (smaller, and what compatible
/// upstreams expect); anything else becomes an array of parts.
fn encode_parts(parts: &[Part], path: &str, d: &mut Diagnostics) -> Result<o::Content, String> {
    if parts.iter().all(|p| matches!(p, Part::Text(_))) {
        let text: String = parts
            .iter()
            .filter_map(|p| {
                if let Part::Text(t) = p {
                    Some(t.as_str())
                } else {
                    None
                }
            })
            .collect();
        return Ok(o::Content::Text(text));
    }
    let mut out = Vec::with_capacity(parts.len());
    for (i, p) in parts.iter().enumerate() {
        let ppath = format!("{path}.content[{i}]");
        out.push(match p {
            Part::Text(t) => o::ContentPart::Text {
                text: t.clone(),
                extra: Map::new(),
            },
            Part::Image(m) => o::ContentPart::ImageUrl {
                image_url: o::ImageUrl {
                    url: media_url(m, &ppath)?,
                    detail: None,
                    extra: Map::new(),
                },
                extra: Map::new(),
            },
            Part::File(m) => o::ContentPart::File {
                file: file_ref(m, &ppath)?,
                extra: Map::new(),
            },
            _ => {
                d.push("part_dropped", &ppath, "not valid in message content");
                continue;
            }
        });
    }
    Ok(o::Content::Parts(out))
}

fn media_url(m: &Media, path: &str) -> Result<String, String> {
    match m {
        Media::Url(u) => Ok(u.clone()),
        Media::Base64 { media_type, data } => Ok(data_url(media_type, data)),
        Media::FileId(_) => Err(format!(
            "image file id at {path} cannot be sent to Chat Completions"
        )),
    }
}

fn file_ref(m: &Media, path: &str) -> Result<o::FileRef, String> {
    let mut f = o::FileRef {
        file_id: None,
        file_data: None,
        filename: None,
        extra: Map::new(),
    };
    match m {
        Media::Base64 { media_type, data } => f.file_data = Some(data_url(media_type, data)),
        Media::Url(u) if u.starts_with("data:") => f.file_data = Some(u.clone()),
        Media::FileId(Opaque {
            vendor: Vendor::OpenAi,
            data,
        }) => f.file_id = Some(data.clone()),
        Media::Url(_) => {
            return Err(format!(
                "document URL at {path}: Chat Completions only accepts inline data or file ids"
            ));
        }
        Media::FileId(_) => {
            return Err(format!(
                "file id at {path} belongs to another vendor's file store"
            ));
        }
    }
    Ok(f)
}
