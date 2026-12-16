//! Gemini requests: decoding a client request into IR and encoding IR as an
//! upstream request.

use super::*;

// ---------------------------------------------------------------------------
// Request: Gemini -> IR
// ---------------------------------------------------------------------------

/// Decodes a client request into IR. The model comes from the URL path.
///
/// # Errors
/// Fails for built-in tools, cached content, several candidates, and part
/// kinds with no portable form.
pub fn decode_request(
    req: &g::GenerateContentRequest,
    model: &str,
    stream: bool,
    target: Protocol,
    d: &mut Diagnostics,
) -> Result<Request, Unconvertible> {
    let deny = |reason: String| Unconvertible::new(ME, target, reason);
    crate::convert::dropped::gemini(req, d);
    if req.cached_content.is_some() {
        return Err(deny(
            "cachedContent is stored in one Google project and cannot be sent elsewhere".into(),
        ));
    }
    if req.cache_control.is_some() {
        return Err(deny("cacheControl has no portable form".into()));
    }
    if req
        .contents
        .iter()
        .chain(req.system_instruction.iter())
        .flat_map(|content| content.parts.iter().flatten())
        .any(|part| part.image_metadata.is_some())
    {
        return Err(deny("imageMetadata has no portable form".into()));
    }
    let gc = req.generation_config.clone().unwrap_or_default();
    if gc.candidate_count.is_some_and(|n| n > 1) {
        return Err(deny(
            "candidateCount > 1 is only supported when the upstream speaks Gemini".into(),
        ));
    }

    let system = req
        .system_instruction
        .as_ref()
        .map(g::Content::text)
        .filter(|t| !t.is_empty())
        .into_iter()
        .collect();

    // Gemini pairs responses with calls by name (ids are optional), so ids
    // are assigned here and looked up by name for the following responses.
    let mut ids = CallIds::default();
    let mut messages = Vec::with_capacity(req.contents.len());
    for (ci, c) in req.contents.iter().enumerate() {
        let role = match c.role.as_deref() {
            Some("model") => Role::Assistant,
            Some("user") | None => Role::User,
            Some(other) => return Err(deny(format!("unknown role `{other}` at contents[{ci}]"))),
        };
        let mut content = Vec::new();
        for (pi, p) in c.parts.iter().flatten().enumerate() {
            let path = format!("contents[{ci}].parts[{pi}]");
            content.extend(decode_part(p, &path, &mut ids, target, d)?);
        }
        if !content.is_empty() {
            messages.push(Message { role, content });
        }
    }

    let mut tools = Vec::new();
    for (ti, t) in req.tools.iter().flatten().enumerate() {
        if let Some(builtin) = t.extra.keys().next() {
            return Err(deny(format!(
                "built-in tool `{builtin}` at tools[{ti}] runs only on Google"
            )));
        }
        for f in t.function_declarations.iter().flatten() {
            check_tool_name(&f.name, ME, target)?;
            let parameters = match (&f.parameters_json_schema, &f.parameters) {
                (Some(s), _) => s.clone(),
                (None, Some(s)) => openapi_to_json_schema(s),
                (None, None) => serde_json::json!({ "type": "object", "properties": {} }),
            };
            tools.push(FunctionTool {
                name: f.name.clone(),
                description: f.description.clone(),
                parameters,
            });
        }
    }

    let tool_choice = match req
        .tool_config
        .as_ref()
        .and_then(|t| t.function_calling_config.as_ref())
    {
        None => ToolChoice::Auto,
        Some(f) => match (&f.mode, f.allowed_function_names.as_deref()) {
            (Some(g::FunctionCallingMode::None), _) => ToolChoice::None,
            (
                Some(g::FunctionCallingMode::Any | g::FunctionCallingMode::Validated),
                Some([one]),
            ) => ToolChoice::Named(one.clone()),
            (Some(g::FunctionCallingMode::Any), _) => ToolChoice::Required,
            _ => ToolChoice::Auto,
        },
    };

    let reasoning = match gc.thinking_config.as_ref() {
        None => Reasoning::Default,
        Some(t) => match (t.thinking_budget, t.thinking_level.as_ref()) {
            (Some(0), _) => Reasoning::Disabled,
            (Some(b), _) if b > 0 => Reasoning::Budget(u32::try_from(b).unwrap_or(u32::MAX)),
            (_, Some(g::ThinkingLevel::Minimal | g::ThinkingLevel::Low)) => {
                Reasoning::Effort(Effort::Low)
            }
            (_, Some(g::ThinkingLevel::Medium)) => Reasoning::Effort(Effort::Medium),
            (_, Some(g::ThinkingLevel::High)) => Reasoning::Effort(Effort::High),
            (_, Some(g::ThinkingLevel::Xhigh)) => Reasoning::Effort(Effort::Max),
            _ => Reasoning::Default,
        },
    };

    let output_format = match (
        gc.response_mime_type.as_deref(),
        &gc.response_json_schema,
        &gc.response_schema,
    ) {
        (_, Some(s), _) => OutputFormat::JsonSchema {
            name: "response".into(),
            schema: s.clone(),
            strict: None,
        },
        (_, None, Some(s)) => OutputFormat::JsonSchema {
            name: "response".into(),
            schema: openapi_to_json_schema(s),
            strict: None,
        },
        (Some("application/json"), None, None) => OutputFormat::JsonObject,
        _ => OutputFormat::Text,
    };

    if req.safety_settings.is_some() {
        d.push(
            "safety_settings_dropped",
            "safetySettings",
            "Gemini safety settings have no portable form",
        );
    }

    Ok(Request {
        model: model.strip_prefix("models/").unwrap_or(model).to_owned(),
        system,
        messages,
        tools,
        tool_choice,
        parallel_tool_calls: None,
        sampling: Sampling {
            temperature: gc.temperature.clone(),
            top_p: gc.top_p.clone(),
            top_k: gc.top_k,
            stop: gc.stop_sequences.clone().unwrap_or_default(),
        },
        max_output_tokens: gc.max_output_tokens,
        reasoning,
        output_format,
        stream,
        user: None,
    })
}

/// Assigns ids to calls that lack one and resolves responses by name.
#[derive(Default)]
pub(super) struct CallIds {
    next: u32,
    /// Unanswered call ids by function name, oldest first.
    open: HashMap<String, Vec<String>>,
}

impl CallIds {
    fn call(&mut self, name: &str, id: Option<&str>) -> String {
        let id = id.map_or_else(
            || {
                self.next += 1;
                format!("call_{}", self.next)
            },
            str::to_owned,
        );
        self.open
            .entry(name.to_owned())
            .or_default()
            .push(id.clone());
        id
    }

    fn response(&mut self, name: &str, id: Option<&str>) -> String {
        if let Some(id) = id {
            if let Some(q) = self.open.get_mut(name) {
                q.retain(|x| x != id);
            }
            return id.to_owned();
        }
        match self.open.get_mut(name) {
            Some(q) if !q.is_empty() => q.remove(0),
            // A response without any call: keep it; pairing repair drops it.
            _ => format!("orphan_{name}"),
        }
    }
}

pub(super) fn decode_part(
    p: &g::Part,
    path: &str,
    ids: &mut CallIds,
    target: Protocol,
    d: &mut Diagnostics,
) -> Result<Vec<Part>, Unconvertible> {
    let deny = |what: &str| {
        Unconvertible::new(ME, target, format!("{what} at {path} cannot be converted"))
    };
    let signature = p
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
    let signature = signature.flatten();

    let mut out = Vec::new();
    if let Some(text) = &p.text {
        if p.thought == Some(true) {
            out.push(Part::Thinking {
                text: text.clone(),
                signature,
            });
            return Ok(out);
        }
        if !text.is_empty() {
            out.push(Part::Text(text.clone()));
        }
    } else if let Some(b) = &p.inline_data {
        out.push(media_part(
            &b.mime_type,
            Media::Base64 {
                media_type: b.mime_type.clone(),
                data: b.data.clone(),
            },
        ));
    } else if let Some(f) = &p.file_data {
        let mime = f.mime_type.clone().unwrap_or_default();
        out.push(media_part(&mime, Media::Url(f.file_uri.clone())));
    } else if let Some(c) = &p.function_call {
        // A signature on a function call belongs to the reasoning that led
        // to it: carry it as a separate signed thinking part so it can be
        // replayed (to Gemini) or wrapped (for other clients).
        if let Some(sig) = signature.clone() {
            out.push(Part::Thinking {
                text: String::new(),
                signature: Some(sig),
            });
        }
        out.push(Part::ToolCall(ToolCall {
            id: ids.call(&c.name, c.id.as_deref()),
            name: c.name.clone(),
            arguments: Arguments::Json(c.args.clone().unwrap_or_else(|| Value::Object(Map::new()))),
        }));
        return Ok(out);
    } else if let Some(r) = &p.function_response {
        out.push(Part::ToolResult(ToolResult {
            call_id: ids.response(&r.name, r.id.as_deref()),
            content: vec![Part::Text(
                r.response
                    .as_ref()
                    .map_or_else(String::new, Value::to_string),
            )],
            is_error: r
                .response
                .as_ref()
                .is_some_and(|v| v.get("error").is_some()),
        }));
        return Ok(out);
    } else if p.executable_code.is_some() || p.code_execution_result.is_some() {
        return Err(deny("code execution part"));
    } else if let Some(kind) = p
        .extra
        .keys()
        .find(|k| !matches!(k.as_str(), "videoMetadata" | "mediaResolution"))
    {
        return Err(deny(&format!("`{kind}` part")));
    }
    if let Some(sig) = signature
        && !out.is_empty()
    {
        // Signature on a text part: keep it attached to the reasoning so it
        // is not lost; Gemini does not enforce these, but recommends them.
        d.push(
            "text_signature_moved",
            path,
            "signature on a text part carried as a reasoning part",
        );
        out.insert(
            0,
            Part::Thinking {
                text: String::new(),
                signature: Some(sig),
            },
        );
    }
    Ok(out)
}

fn media_part(mime: &str, m: Media) -> Part {
    if mime.starts_with("image/") {
        Part::Image(m)
    } else {
        Part::File(m)
    }
}

/// Converts Gemini's OpenAPI-subset schema (uppercase `"OBJECT"` types,
/// `nullable`) into standard JSON Schema.
pub(super) fn openapi_to_json_schema(s: &Value) -> Value {
    match s {
        Value::Object(m) => {
            let mut out = Map::with_capacity(m.len());
            for (k, v) in m {
                match k.as_str() {
                    "type" => {
                        let t = v
                            .as_str()
                            .map_or_else(|| v.clone(), |t| Value::String(t.to_ascii_lowercase()));
                        let nullable = m.get("nullable").and_then(Value::as_bool).unwrap_or(false);
                        out.insert(
                            "type".into(),
                            if nullable {
                                serde_json::json!([t, "null"])
                            } else {
                                t
                            },
                        );
                    }
                    "nullable" | "propertyOrdering" => {}
                    _ => {
                        out.insert(k.clone(), openapi_to_json_schema(v));
                    }
                }
            }
            Value::Object(out)
        }
        Value::Array(a) => Value::Array(a.iter().map(openapi_to_json_schema).collect()),
        other => other.clone(),
    }
}

// ---------------------------------------------------------------------------
// Request: IR -> Gemini
// ---------------------------------------------------------------------------

/// Encodes an IR request for a Gemini upstream. The model goes in the URL;
/// the body does not carry it.
///
/// # Errors
/// Fails for media Gemini cannot fetch (arbitrary image URLs) and other
/// vendors' file ids.
pub fn encode_request(
    ir: &Request,
    source: Protocol,
    d: &mut Diagnostics,
) -> Result<g::GenerateContentRequest, Unconvertible> {
    let deny = |reason: String| Unconvertible::new(source, ME, reason);
    let mut ir = ir.clone();
    ir.normalize_tool_pairing(d);

    // Names of calls, for responses (Gemini pairs them by name).
    let names: HashMap<String, String> = ir
        .messages
        .iter()
        .flat_map(|m| &m.content)
        .filter_map(|p| match p {
            Part::ToolCall(c) => Some((c.id.clone(), c.name.clone())),
            _ => None,
        })
        .collect();

    let mut contents = Vec::with_capacity(ir.messages.len());
    for (mi, m) in ir.messages.iter().enumerate() {
        let mut parts: Vec<g::Part> = Vec::new();
        // A pending Gemini signature (from a signed thinking part) waiting
        // for the function call or text it belongs to.
        let mut pending: Option<String> = None;
        let mut step_signed = false;
        let mut first_call_in_step: Option<usize> = None;
        for (pi, p) in m.content.iter().enumerate() {
            let path = format!("messages[{mi}].content[{pi}]");
            match p {
                Part::Text(t) if t.is_empty() => {}
                Part::Text(t) => parts.push(g::Part {
                    text: Some(t.clone()),
                    thought_signature: pending.take(),
                    ..g::Part::default()
                }),
                Part::Image(media) | Part::File(media) => {
                    parts.push(encode_media(media, &path).map_err(&deny)?)
                }
                Part::ToolCall(c) => {
                    let (args, wrapped) = c.arguments.to_object();
                    if wrapped {
                        d.push(
                            "tool_arguments_not_json",
                            &path,
                            "arguments were not a JSON object; wrapped as {\"_raw\": ...}",
                        );
                    }
                    let sig = pending.take();
                    step_signed |= sig.is_some();
                    first_call_in_step.get_or_insert(parts.len());
                    parts.push(g::Part {
                        function_call: Some(g::FunctionCall {
                            name: c.name.clone(),
                            args: Some(args),
                            id: Some(c.id.clone()),
                            extra: Map::new(),
                        }),
                        thought_signature: sig,
                        ..g::Part::default()
                    });
                }
                Part::ToolResult(r) => {
                    let name = names
                        .get(&r.call_id)
                        .cloned()
                        .unwrap_or_else(|| "tool".into());
                    parts.push(g::Part {
                        function_response: Some(g::FunctionResponse {
                            name,
                            response: Some(tool_result_object(r)),
                            id: Some(r.call_id.clone()),
                            extra: Map::new(),
                        }),
                        ..g::Part::default()
                    });
                }
                Part::Thinking { text, signature } => {
                    let sig = gemini_signature(signature.as_ref());
                    if text.is_empty() {
                        // Signature-only reasoning: attach to the next part.
                        pending = sig;
                    } else if m.role == Role::Assistant {
                        parts.push(g::Part {
                            text: Some(text.clone()),
                            thought: Some(true),
                            thought_signature: sig,
                            ..g::Part::default()
                        });
                    }
                    if signature
                        .as_ref()
                        .is_some_and(|o| o.vendor != Vendor::Google)
                    {
                        d.push(
                            "thinking_signature_dropped",
                            &path,
                            "Gemini cannot verify another vendor's signature",
                        );
                    }
                }
                Part::RedactedThinking(o) => {
                    if o.vendor == Vendor::Google {
                        pending = Some(o.data.clone());
                    } else {
                        d.push(
                            "thinking_signature_dropped",
                            &path,
                            "encrypted reasoning from another vendor was dropped",
                        );
                    }
                }
            }
        }
        // Gemini validates the first function call of each model step. If
        // no real signature reached any call (history from another vendor),
        // use the documented placeholder on the first one only.
        if m.role == Role::Assistant
            && !step_signed
            && let Some(i) = first_call_in_step
        {
            parts[i].thought_signature = Some(BYPASS_SIGNATURE.to_owned());
            d.push("thought_signature_placeholder", format!("messages[{mi}]"), "no Gemini signature for this step's function call; used the documented placeholder");
        }
        if parts.is_empty() {
            continue;
        }
        contents.push(g::Content {
            role: Some(match m.role {
                Role::User => "user".to_owned(),
                Role::Assistant => "model".to_owned(),
            }),
            parts: Some(parts),
            extra: Map::new(),
        });
    }

    let tools = (!ir.tools.is_empty()).then(|| {
        vec![g::Tool {
            function_declarations: Some(
                ir.tools
                    .iter()
                    .map(|t| g::FunctionDeclaration {
                        name: t.name.clone(),
                        description: t.description.clone(),
                        parameters: None,
                        parameters_json_schema: Some(t.parameters.clone()),
                        extra: Map::new(),
                    })
                    .collect(),
            ),
            extra: Map::new(),
        }]
    });
    let function_calling_config = match (&ir.tool_choice, ir.tools.is_empty()) {
        (ToolChoice::Auto, _) | (_, true) => None,
        (ToolChoice::None, _) => Some(g::FunctionCallingConfig {
            mode: Some(g::FunctionCallingMode::None),
            ..Default::default()
        }),
        (ToolChoice::Required, _) => Some(g::FunctionCallingConfig {
            mode: Some(g::FunctionCallingMode::Any),
            ..Default::default()
        }),
        (ToolChoice::Named(n), _) => Some(g::FunctionCallingConfig {
            mode: Some(g::FunctionCallingMode::Any),
            allowed_function_names: Some(vec![n.clone()]),
            extra: Map::new(),
        }),
    };

    let thinking_config = match ir.reasoning {
        Reasoning::Default => None,
        Reasoning::Disabled => Some(g::ThinkingConfig {
            thinking_budget: Some(0),
            ..Default::default()
        }),
        Reasoning::Effort(e) => Some(g::ThinkingConfig {
            include_thoughts: Some(true),
            thinking_budget: Some(
                i32::try_from(e.to_budget(ir.max_output_tokens)).unwrap_or(i32::MAX),
            ),
            ..Default::default()
        }),
        Reasoning::Budget(b) => Some(g::ThinkingConfig {
            include_thoughts: Some(true),
            thinking_budget: Some(i32::try_from(b).unwrap_or(i32::MAX)),
            ..Default::default()
        }),
    };
    let (response_mime_type, response_json_schema) = match &ir.output_format {
        OutputFormat::Text => (None, None),
        OutputFormat::JsonObject => (Some("application/json".to_owned()), None),
        OutputFormat::JsonSchema { schema, .. } => {
            (Some("application/json".to_owned()), Some(schema.clone()))
        }
    };
    if ir.parallel_tool_calls == Some(false) {
        d.push(
            "parallel_tool_calls_dropped",
            "parallel_tool_calls",
            "Gemini has no switch for parallel function calls",
        );
    }

    Ok(g::GenerateContentRequest {
        contents,
        system_instruction: (!ir.system.is_empty()).then(|| g::Content {
            role: None,
            parts: Some(vec![g::Part {
                text: Some(ir.system.join("\n\n")),
                ..g::Part::default()
            }]),
            extra: Map::new(),
        }),
        generation_config: Some(g::GenerationConfig {
            max_output_tokens: ir.max_output_tokens,
            temperature: ir.sampling.temperature.clone(),
            top_p: ir.sampling.top_p.clone(),
            top_k: ir.sampling.top_k,
            stop_sequences: (!ir.sampling.stop.is_empty()).then(|| ir.sampling.stop.clone()),
            candidate_count: None,
            response_mime_type,
            response_json_schema,
            response_schema: None,
            thinking_config,
            extra: Map::new(),
        }),
        tools,
        tool_config: function_calling_config.map(|f| g::ToolConfig {
            function_calling_config: Some(f),
            extra: Map::new(),
        }),
        safety_settings: None,
        cached_content: None,
        cache_control: None,
        service_tier: None,
        model: None,
        extra: Map::new(),
    })
}

/// Gemini signature for a thinking part: Google's own, or nothing.
fn gemini_signature(sig: Option<&Opaque>) -> Option<String> {
    sig.filter(|o| o.vendor == Vendor::Google)
        .map(|o| o.data.clone())
}

/// `functionResponse.response` must be an object. JSON-object text is
/// passed through; anything else becomes `{"output": text}`.
fn tool_result_object(r: &ToolResult) -> Value {
    let text: String = r
        .content
        .iter()
        .filter_map(|p| {
            if let Part::Text(t) = p {
                Some(t.as_str())
            } else {
                None
            }
        })
        .collect();
    let mut v = match serde_json::from_str::<Value>(&text) {
        Ok(v @ Value::Object(_)) => v,
        _ => serde_json::json!({ "output": text }),
    };
    if r.is_error
        && let Value::Object(m) = &mut v
        && !m.contains_key("error")
    {
        m.insert("error".into(), Value::Bool(true));
    }
    v
}

fn encode_media(m: &Media, path: &str) -> Result<g::Part, String> {
    match m {
        Media::Base64 { media_type, data } => Ok(g::Part {
            inline_data: Some(g::Blob {
                mime_type: media_type.clone(),
                data: data.clone(),
                extra: Map::new(),
            }),
            ..g::Part::default()
        }),
        Media::Url(u) if u.starts_with("data:") => {
            let (media_type, data) =
                parse_data_url(u).ok_or_else(|| format!("invalid data URL at {path}"))?;
            Ok(g::Part {
                inline_data: Some(g::Blob {
                    mime_type: media_type,
                    data,
                    extra: Map::new(),
                }),
                ..g::Part::default()
            })
        }
        // fileData accepts Gemini file URIs and some public URLs (YouTube,
        // gs://); arbitrary web images are not fetched by the API.
        Media::Url(u)
            if u.contains("generativelanguage.googleapis.com/")
                || u.starts_with("gs://")
                || u.contains("youtube.com/") =>
        {
            Ok(g::Part {
                file_data: Some(g::FileData {
                    file_uri: u.clone(),
                    mime_type: None,
                    extra: Map::new(),
                }),
                ..g::Part::default()
            })
        }
        Media::Url(_) => Err(format!(
            "media URL at {path}: Gemini only accepts inline data or Gemini file URIs"
        )),
        Media::FileId(Opaque {
            vendor: Vendor::Google,
            data,
        }) => Ok(g::Part {
            file_data: Some(g::FileData {
                file_uri: data.clone(),
                mime_type: None,
                extra: Map::new(),
            }),
            ..g::Part::default()
        }),
        Media::FileId(_) => Err(format!(
            "file id at {path} belongs to another vendor's file store"
        )),
    }
}
