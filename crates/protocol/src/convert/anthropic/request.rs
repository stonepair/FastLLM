//! Anthropic Messages requests: decoding a client request into IR and encoding IR as an
//! upstream request.

use super::*;

// ---------------------------------------------------------------------------
// Request: Anthropic -> IR
// ---------------------------------------------------------------------------

/// Decodes a client request into IR. `target` is only used in errors.
///
/// # Errors
/// Fails for content that has no portable form (server tools, unknown
/// blocks or roles).
pub fn decode_request(
    req: &a::MessagesRequest,
    target: Protocol,
    d: &mut Diagnostics,
) -> Result<Request, Unconvertible> {
    let deny = |reason: String| Unconvertible::new(ME, target, reason);
    crate::convert::dropped::anthropic(req, d);

    let mut system = Vec::new();
    match &req.system {
        None => {}
        Some(a::System::Text(t)) => system.push(t.clone()),
        Some(a::System::Blocks(blocks)) => {
            for (i, b) in blocks.iter().enumerate() {
                match b {
                    a::SystemBlock::Text(t) => {
                        if t.cache_control.is_some() {
                            d.push(
                                "cache_control_dropped",
                                format!("system[{i}]"),
                                "prompt-cache breakpoints have no portable form",
                            );
                        }
                        system.push(t.text.clone());
                    }
                    a::SystemBlock::Other(_) => {
                        return Err(deny(format!("unsupported system block at system[{i}]")));
                    }
                }
            }
        }
    }

    let mut messages = Vec::with_capacity(req.messages.len());
    for (mi, m) in req.messages.iter().enumerate() {
        let (role, body) = match m {
            a::Message::User(b) => (Role::User, b),
            a::Message::Assistant(b) => (Role::Assistant, b),
            a::Message::System(b) => {
                // Mid-conversation system message: fold into instructions.
                d.push(
                    "system_message_folded",
                    format!("messages[{mi}]"),
                    "moved to the top-level system instruction",
                );
                system.push(content_text(&body_blocks(&b.content)));
                continue;
            }
            a::Message::Other(_) => return Err(deny(format!("unknown role at messages[{mi}]"))),
        };
        let mut content = Vec::new();
        for (bi, block) in body_blocks(&body.content).iter().enumerate() {
            let path = format!("messages[{mi}].content[{bi}]");
            content.push(decode_block(block, &path, target, d)?);
        }
        messages.push(Message { role, content });
    }

    let mut tools = Vec::new();
    for (i, t) in req.tools.iter().flatten().enumerate() {
        match t {
            a::Tool::Custom(c) => {
                check_tool_name(&c.name, ME, target)?;
                if c.cache_control.is_some() {
                    d.push(
                        "cache_control_dropped",
                        format!("tools[{i}]"),
                        "prompt-cache breakpoints have no portable form",
                    );
                }
                tools.push(FunctionTool {
                    name: c.name.clone(),
                    description: c.description.clone(),
                    parameters: c.input_schema.clone(),
                });
            }
            a::Tool::Other(v) => {
                let kind = v.get("type").and_then(Value::as_str).unwrap_or("unknown");
                return Err(deny(format!("server tool `{kind}` runs only on Anthropic")));
            }
        }
    }

    let (tool_choice, parallel_tool_calls) = match &req.tool_choice {
        None => (ToolChoice::Auto, None),
        Some(a::ToolChoice::Auto {
            disable_parallel_tool_use,
            ..
        }) => (ToolChoice::Auto, disable_parallel_tool_use.map(|x| !x)),
        Some(a::ToolChoice::Any {
            disable_parallel_tool_use,
            ..
        }) => (ToolChoice::Required, disable_parallel_tool_use.map(|x| !x)),
        Some(a::ToolChoice::Tool {
            name,
            disable_parallel_tool_use,
            ..
        }) => (
            ToolChoice::Named(name.clone()),
            disable_parallel_tool_use.map(|x| !x),
        ),
        Some(a::ToolChoice::None { .. }) => (ToolChoice::None, None),
        Some(a::ToolChoice::Other(_)) => return Err(deny("unknown tool_choice".into())),
    };

    let reasoning = match &req.thinking {
        None => effort_from_output_config(req.output_config.as_ref()),
        Some(a::ThinkingConfig::Enabled { budget_tokens, .. }) => Reasoning::Budget(*budget_tokens),
        Some(a::ThinkingConfig::Disabled { .. }) => Reasoning::Disabled,
        Some(a::ThinkingConfig::Adaptive { .. } | a::ThinkingConfig::BetweenTools { .. }) => {
            match effort_from_output_config(req.output_config.as_ref()) {
                Reasoning::Default => Reasoning::Effort(Effort::Medium),
                r => r,
            }
        }
        Some(a::ThinkingConfig::Other(_)) => {
            d.push(
                "thinking_mode_unknown",
                "thinking",
                "unknown thinking mode; using the model default",
            );
            Reasoning::Default
        }
    };

    let output_format = match req.output_config.as_ref().and_then(|o| o.format.as_ref()) {
        Some(f) if f.get("type").and_then(Value::as_str) == Some("json_schema") => {
            OutputFormat::JsonSchema {
                name: "response".into(),
                schema: f
                    .get("schema")
                    .cloned()
                    .unwrap_or(Value::Object(Map::new())),
                strict: None,
            }
        }
        Some(_) => {
            d.push(
                "output_format_unknown",
                "output_config.format",
                "unknown output format; using text",
            );
            OutputFormat::Text
        }
        None => OutputFormat::Text,
    };

    if req.cache_control.is_some() {
        d.push(
            "cache_control_dropped",
            "cache_control",
            "prompt-cache breakpoints have no portable form",
        );
    }

    Ok(Request {
        model: req.model.clone(),
        system,
        messages,
        tools,
        tool_choice,
        parallel_tool_calls,
        sampling: Sampling {
            temperature: req.temperature.clone(),
            top_p: req.top_p.clone(),
            top_k: req.top_k,
            stop: req.stop_sequences.clone().unwrap_or_default(),
        },
        max_output_tokens: req.max_tokens,
        reasoning,
        output_format,
        stream: req.is_stream(),
        user: req.metadata.as_ref().and_then(|m| m.user_id.clone()),
    })
}

fn effort_from_output_config(cfg: Option<&a::OutputConfig>) -> Reasoning {
    match cfg.and_then(|c| c.effort.as_ref()) {
        Some(a::Effort::Low) => Reasoning::Effort(Effort::Low),
        Some(a::Effort::Medium) => Reasoning::Effort(Effort::Medium),
        Some(a::Effort::High) => Reasoning::Effort(Effort::High),
        Some(a::Effort::Xhigh | a::Effort::Max) => Reasoning::Effort(Effort::Max),
        Some(a::Effort::Other(_)) | None => Reasoning::Default,
    }
}

fn body_blocks(c: &a::Content) -> Vec<a::ContentBlock> {
    match c {
        a::Content::Text(t) => vec![a::ContentBlock::Text(a::TextBlock {
            text: t.clone(),
            cache_control: None,
            citations: Nullable::Absent,
            extra: Map::new(),
        })],
        a::Content::Blocks(b) => b.clone(),
    }
}

fn content_text(blocks: &[a::ContentBlock]) -> String {
    blocks
        .iter()
        .filter_map(|b| match b {
            a::ContentBlock::Text(t) => Some(t.text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn decode_block(
    b: &a::ContentBlock,
    path: &str,
    target: Protocol,
    d: &mut Diagnostics,
) -> Result<Part, Unconvertible> {
    let deny = |reason: String| Unconvertible::new(ME, target, reason);
    Ok(match b {
        a::ContentBlock::Text(t) => {
            if t.cache_control.is_some() {
                d.push(
                    "cache_control_dropped",
                    path,
                    "prompt-cache breakpoints have no portable form",
                );
            }
            Part::Text(t.text.clone())
        }
        a::ContentBlock::Image(img) => Part::Image(decode_source(&img.source, path, target)?),
        a::ContentBlock::Document(doc) => Part::File(decode_document(&doc.source, path, target)?),
        a::ContentBlock::ToolUse(t) => Part::ToolCall(ToolCall {
            id: t.id.clone(),
            name: t.name.clone(),
            arguments: Arguments::Json(t.input.clone()),
        }),
        a::ContentBlock::ToolResult(r) => {
            let is_error = match (&r.status, r.is_error) {
                (None, is_error) => is_error.unwrap_or(false),
                (Some(_), Some(_)) => {
                    return Err(deny(format!(
                        "tool_result at {path} mixes status and is_error"
                    )));
                }
                (Some(a::ToolResultStatus::Completed), None) => false,
                (Some(a::ToolResultStatus::Failed), None) => true,
                (Some(status), None) => {
                    return Err(deny(format!(
                        "tool_result status `{status}` at {path} has no portable form"
                    )));
                }
            };
            let mut content = Vec::new();
            if let Some(c) = &r.content {
                for (i, inner) in body_blocks(c).iter().enumerate() {
                    let p = format!("{path}.content[{i}]");
                    match decode_block(inner, &p, target, d)? {
                        part @ (Part::Text(_) | Part::Image(_)) => content.push(part),
                        _ => {
                            return Err(deny(format!(
                                "unsupported block inside tool_result at {p}"
                            )));
                        }
                    }
                }
            }
            Part::ToolResult(ToolResult {
                call_id: r.tool_use_id.clone(),
                content,
                is_error,
            })
        }
        a::ContentBlock::Thinking(t) => Part::Thinking {
            text: t.thinking.clone(),
            signature: decode_signature(&t.signature),
        },
        a::ContentBlock::RedactedThinking(r) => match decode_signature(&r.data) {
            Some(o) => Part::RedactedThinking(o),
            None => return Ok(Part::Text(String::new())),
        },
        a::ContentBlock::ServerToolUse(t) => {
            return Err(deny(format!(
                "server tool call `{}` at {path} runs only on Anthropic",
                t.name
            )));
        }
        a::ContentBlock::Other(v) => {
            let kind = v.get("type").and_then(Value::as_str).unwrap_or("unknown");
            return Err(deny(format!(
                "unsupported content block `{kind}` at {path}"
            )));
        }
    })
}

fn decode_source(s: &a::ImageSource, path: &str, target: Protocol) -> Result<Media, Unconvertible> {
    Ok(match s {
        a::ImageSource::Base64 {
            media_type, data, ..
        } => Media::Base64 {
            media_type: media_type.clone(),
            data: data.clone(),
        },
        a::ImageSource::Url { url, .. } => Media::Url(url.clone()),
        a::ImageSource::File { file_id, .. } => Media::FileId(Opaque {
            vendor: Vendor::Anthropic,
            data: file_id.clone(),
        }),
        a::ImageSource::Other(_) => {
            return Err(Unconvertible::new(
                ME,
                target,
                format!("unsupported image source at {path}"),
            ));
        }
    })
}

fn decode_document(source: &Value, path: &str, target: Protocol) -> Result<Media, Unconvertible> {
    let field = |k: &str| source.get(k).and_then(Value::as_str).map(str::to_owned);
    match source.get("type").and_then(Value::as_str) {
        Some("base64") => Ok(Media::Base64 {
            media_type: field("media_type").unwrap_or_else(|| "application/pdf".into()),
            data: field("data").unwrap_or_default(),
        }),
        Some("url") => field("url").map(Media::Url).ok_or_else(|| {
            Unconvertible::new(ME, target, format!("document url missing at {path}"))
        }),
        Some("file") => field("file_id")
            .map(|id| {
                Media::FileId(Opaque {
                    vendor: Vendor::Anthropic,
                    data: id,
                })
            })
            .ok_or_else(|| {
                Unconvertible::new(ME, target, format!("document file_id missing at {path}"))
            }),
        other => Err(Unconvertible::new(
            ME,
            target,
            format!(
                "unsupported document source `{}` at {path}",
                other.unwrap_or("unknown")
            ),
        )),
    }
}

// ---------------------------------------------------------------------------
// Request: IR -> Anthropic
// ---------------------------------------------------------------------------

/// Encodes an IR request for an Anthropic upstream. `upstream_model` is the
/// already-mapped model name.
///
/// # Errors
/// Fails for content Anthropic cannot accept (e.g. another vendor's file
/// ids).
pub fn encode_request(
    ir: &Request,
    upstream_model: &str,
    source: Protocol,
    d: &mut Diagnostics,
) -> Result<a::MessagesRequest, Unconvertible> {
    // Every target rejects unanswered tool calls and orphaned results.
    let mut ir = ir.clone();
    ir.normalize_tool_pairing(d);
    let ir = &ir;

    let mut ids = IdMap::default();

    let mut messages: Vec<(Role, Vec<a::ContentBlock>)> = Vec::new();
    for (mi, m) in ir.messages.iter().enumerate() {
        let mut blocks = Vec::new();
        for (pi, p) in m.content.iter().enumerate() {
            let path = format!("messages[{mi}].content[{pi}]");
            if let Some(b) = encode_part(p, &path, &mut ids, source, Audience::Upstream, d)? {
                blocks.push(b);
            }
        }
        if blocks.is_empty() {
            continue;
        }
        // Anthropic merges consecutive same-role turns anyway; doing it here
        // keeps tool_result blocks grouped in one user message, as required.
        match messages.last_mut() {
            Some((r, prev)) if *r == m.role => prev.extend(blocks),
            _ => messages.push((m.role, blocks)),
        }
    }
    let messages = messages
        .into_iter()
        .map(|(role, blocks)| {
            let body = a::InputMessage {
                content: a::Content::Blocks(blocks),
                extra: Map::new(),
            };
            match role {
                Role::User => a::Message::User(body),
                Role::Assistant => a::Message::Assistant(body),
            }
        })
        .collect();

    let mut tools = Vec::new();
    for t in &ir.tools {
        check_tool_name(&t.name, source, ME)?;
        tools.push(a::Tool::Custom(Box::new(a::CustomTool {
            kind: None,
            name: t.name.clone(),
            description: t.description.clone(),
            input_schema: t.parameters.clone(),
            cache_control: None,
            strict: None,
            extra: Map::new(),
        })));
    }

    let disable_parallel = ir.parallel_tool_calls.map(|p| !p);
    let tool_choice = match (&ir.tool_choice, ir.tools.is_empty()) {
        (ToolChoice::Auto, true) => None,
        (ToolChoice::Auto, false) => disable_parallel.map(|_| a::ToolChoice::Auto {
            disable_parallel_tool_use: disable_parallel,
            extra: Map::new(),
        }),
        (ToolChoice::None, _) => Some(a::ToolChoice::None { extra: Map::new() }),
        (ToolChoice::Required, _) => Some(a::ToolChoice::Any {
            disable_parallel_tool_use: disable_parallel,
            extra: Map::new(),
        }),
        (ToolChoice::Named(n), _) => Some(a::ToolChoice::Tool {
            name: n.clone(),
            disable_parallel_tool_use: disable_parallel,
            extra: Map::new(),
        }),
    };

    // Anthropic requires max_tokens and a thinking budget below it.
    let mut max_tokens = ir.max_output_tokens.unwrap_or(DEFAULT_MAX_TOKENS);
    let thinking = match ir.reasoning {
        Reasoning::Default => None,
        Reasoning::Disabled => Some(a::ThinkingConfig::Disabled { extra: Map::new() }),
        Reasoning::Effort(e) => Some(budget_config(
            e.to_budget(ir.max_output_tokens),
            &mut max_tokens,
            d,
        )),
        Reasoning::Budget(b) => Some(budget_config(b, &mut max_tokens, d)),
    };
    if ir.max_output_tokens.is_none() {
        d.push(
            "max_tokens_defaulted",
            "max_tokens",
            format!("Anthropic requires max_tokens; using {max_tokens}"),
        );
    }

    let output_config = match &ir.output_format {
        OutputFormat::Text => None,
        OutputFormat::JsonObject => {
            d.push(
                "json_object_as_schema",
                "output_format",
                "Anthropic has no JSON-object mode; using an open object schema",
            );
            Some(json_schema_config(&serde_json::json!({ "type": "object" })))
        }
        OutputFormat::JsonSchema { schema, .. } => Some(json_schema_config(schema)),
    };

    let thinking_on = thinking_on(&ir.reasoning);
    if thinking_on && (ir.sampling.temperature.is_some() || ir.sampling.top_p.is_some()) {
        d.push(
            "sampling_dropped_with_thinking",
            "temperature",
            "Anthropic does not accept temperature/top_p with thinking",
        );
    }

    Ok(a::MessagesRequest {
        model: upstream_model.to_owned(),
        messages,
        max_tokens: Some(max_tokens),
        system: (!ir.system.is_empty()).then(|| a::System::Text(ir.system.join("\n\n"))),
        stream: ir.stream.then_some(true),
        stop_sequences: (!ir.sampling.stop.is_empty()).then(|| ir.sampling.stop.clone()),
        tools: (!tools.is_empty()).then_some(tools),
        tool_choice,
        thinking,
        output_config,
        cache_control: None,
        metadata: ir.user.clone().map(|u| a::Metadata {
            user_id: Some(u),
            extra: Map::new(),
        }),
        service_tier: None,
        speed: None,
        // Anthropic rejects temperature and top_p together with thinking.
        temperature: if thinking_on {
            None
        } else {
            ir.sampling.temperature.clone()
        },
        top_p: if thinking_on {
            None
        } else {
            ir.sampling.top_p.clone()
        },
        top_k: ir.sampling.top_k,
        extra: Map::new(),
    })
}

/// Used when the client sets no output limit.
const DEFAULT_MAX_TOKENS: u32 = 8192;

fn thinking_on(r: &Reasoning) -> bool {
    matches!(r, Reasoning::Effort(_) | Reasoning::Budget(_))
}

fn budget_config(budget: u32, max_tokens: &mut u32, d: &mut Diagnostics) -> a::ThinkingConfig {
    let budget = budget.max(1024);
    if *max_tokens <= budget {
        let raised = budget + 1024;
        d.push(
            "max_tokens_raised",
            "max_tokens",
            format!("raised to {raised} to fit the thinking budget of {budget}"),
        );
        *max_tokens = raised;
    }
    a::ThinkingConfig::Enabled {
        budget_tokens: budget,
        display: None,
        extra: Map::new(),
    }
}

fn json_schema_config(schema: &Value) -> a::OutputConfig {
    a::OutputConfig {
        effort: None,
        format: Some(serde_json::json!({ "type": "json_schema", "schema": schema })),
        extra: Map::new(),
    }
}

/// Maps tool-call ids to forms Anthropic accepts, consistently within one
/// request so calls and results still pair up.
#[derive(Default)]
pub(super) struct IdMap(HashMap<String, String>);

impl IdMap {
    fn get(&mut self, id: &str, path: &str, d: &mut Diagnostics) -> String {
        if let Some(v) = self.0.get(id) {
            return v.clone();
        }
        let mapped = anthropic_tool_id(id);
        if mapped != id {
            d.push(
                "tool_call_id_rewritten",
                path,
                format!("`{id}` is not a valid Anthropic id"),
            );
        }
        self.0.insert(id.to_owned(), mapped.clone());
        mapped
    }
}

/// Who receives the encoded blocks.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Audience {
    /// The Anthropic API, which verifies every thinking signature.
    Upstream,
    /// An Anthropic client, which stores blocks and sends them back
    /// verbatim on the next turn.
    Client,
}

/// Decodes a thinking signature: the gateway's envelope around reasoning
/// from another vendor, or Anthropic's own.
fn decode_signature(sig: &str) -> Option<Opaque> {
    unwrap_reasoning(sig).unwrap_or_else(|| {
        Some(Opaque {
            vendor: Vendor::Anthropic,
            data: sig.to_owned(),
        })
    })
}

pub(super) fn encode_part(
    p: &Part,
    path: &str,
    ids: &mut IdMap,
    source: Protocol,
    audience: Audience,
    d: &mut Diagnostics,
) -> Result<Option<a::ContentBlock>, Unconvertible> {
    let deny = |reason: String| Unconvertible::new(source, ME, reason);
    Ok(Some(match p {
        Part::Text(t) if t.is_empty() => return Ok(None),
        Part::Text(t) => a::ContentBlock::Text(a::TextBlock {
            text: t.clone(),
            cache_control: None,
            citations: Nullable::Absent,
            extra: Map::new(),
        }),
        Part::Image(m) => a::ContentBlock::Image(a::ImageBlock {
            source: encode_image(m, path).map_err(deny)?,
            cache_control: None,
            extra: Map::new(),
        }),
        Part::File(m) => a::ContentBlock::Document(a::DocumentBlock {
            source: encode_document(m, path).map_err(deny)?,
            cache_control: None,
            extra: Map::new(),
        }),
        Part::ToolCall(c) => {
            let (input, wrapped) = c.arguments.to_object();
            if wrapped {
                d.push(
                    "tool_arguments_not_json",
                    path,
                    "arguments were not a JSON object; wrapped as {\"_raw\": ...}",
                );
            }
            a::ContentBlock::ToolUse(a::ToolUseBlock {
                id: ids.get(&c.id, path, d),
                name: c.name.clone(),
                input,
                cache_control: None,
                extra: Map::new(),
            })
        }
        Part::ToolResult(r) => {
            let mut blocks = Vec::new();
            for (i, inner) in r.content.iter().enumerate() {
                if let Some(b) = encode_part(
                    inner,
                    &format!("{path}.content[{i}]"),
                    ids,
                    source,
                    audience,
                    d,
                )? {
                    blocks.push(b);
                }
            }
            a::ContentBlock::ToolResult(a::ToolResultBlock {
                tool_use_id: ids.get(&r.call_id, path, d),
                content: Some(a::Content::Blocks(blocks)),
                is_error: r.is_error.then_some(true),
                status: None,
                cache_control: None,
                extra: Map::new(),
            })
        }
        Part::Thinking { text, signature } => match (signature, audience) {
            (
                Some(Opaque {
                    vendor: Vendor::Anthropic,
                    data,
                }),
                _,
            ) => a::ContentBlock::Thinking(a::ThinkingBlock {
                thinking: text.clone(),
                signature: data.clone(),
                extra: Map::new(),
            }),
            // A client replays blocks verbatim, so foreign or unsigned
            // reasoning rides in a gateway envelope and is recovered on the
            // next turn (DeepSeek, for one, requires reasoning_content back
            // on tool-call turns).
            (other, Audience::Client) => a::ContentBlock::Thinking(a::ThinkingBlock {
                thinking: text.clone(),
                signature: wrap_reasoning(other.as_ref()),
                extra: Map::new(),
            }),
            // The Anthropic API rejects thinking it did not sign.
            (_, Audience::Upstream) => {
                d.push(
                    "thinking_dropped",
                    path,
                    "reasoning from another vendor cannot be replayed to Anthropic",
                );
                return Ok(None);
            }
        },
        Part::RedactedThinking(o) if o.vendor == Vendor::Anthropic => {
            a::ContentBlock::RedactedThinking(a::RedactedThinkingBlock {
                data: o.data.clone(),
                extra: Map::new(),
            })
        }
        Part::RedactedThinking(o) if audience == Audience::Client => {
            a::ContentBlock::RedactedThinking(a::RedactedThinkingBlock {
                data: wrap_reasoning(Some(o)),
                extra: Map::new(),
            })
        }
        Part::RedactedThinking(_) => {
            d.push(
                "thinking_signature_dropped",
                path,
                "encrypted reasoning from another vendor was dropped",
            );
            return Ok(None);
        }
    }))
}

fn encode_image(m: &Media, path: &str) -> Result<a::ImageSource, String> {
    Ok(match m {
        Media::Url(u) if u.starts_with("data:") => {
            let (media_type, data) = crate::convert::util::parse_data_url(u)
                .ok_or_else(|| format!("invalid data URL at {path}"))?;
            a::ImageSource::Base64 {
                media_type,
                data,
                extra: Map::new(),
            }
        }
        Media::Url(u) => a::ImageSource::Url {
            url: u.clone(),
            extra: Map::new(),
        },
        Media::Base64 { media_type, data } => a::ImageSource::Base64 {
            media_type: media_type.clone(),
            data: data.clone(),
            extra: Map::new(),
        },
        Media::FileId(Opaque {
            vendor: Vendor::Anthropic,
            data,
        }) => a::ImageSource::File {
            file_id: data.clone(),
            extra: Map::new(),
        },
        Media::FileId(_) => {
            return Err(format!(
                "file id at {path} belongs to another vendor's file store"
            ));
        }
    })
}

fn encode_document(m: &Media, path: &str) -> Result<Value, String> {
    Ok(match m {
        Media::Url(u) if u.starts_with("data:") => {
            let (media_type, data) = crate::convert::util::parse_data_url(u)
                .ok_or_else(|| format!("invalid data URL at {path}"))?;
            serde_json::json!({ "type": "base64", "media_type": media_type, "data": data })
        }
        Media::Url(u) => serde_json::json!({ "type": "url", "url": u }),
        Media::Base64 { media_type, data } => {
            serde_json::json!({ "type": "base64", "media_type": media_type, "data": data })
        }
        Media::FileId(Opaque {
            vendor: Vendor::Anthropic,
            data,
        }) => serde_json::json!({ "type": "file", "file_id": data }),
        Media::FileId(_) => {
            return Err(format!(
                "file id at {path} belongs to another vendor's file store"
            ));
        }
    })
}
