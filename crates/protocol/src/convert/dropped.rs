//! Fields a converted request loses: whatever a protocol's types keep in
//! `extra` (vendor extensions, parameters released after this version)
//! has no place in the IR, so a conversion drops it. Each one is reported
//! as an `unknown_field_dropped` diagnostic naming where it was, so a
//! client whose parameter did nothing can be told why.
//!
//! Passthrough is unaffected: it forwards the client's bytes, `extra`
//! included.
//!
//! Fields a decoder already refuses or reports on its own (OpenAI's
//! `audio`, Responses' `background`, Gemini's built-in tools, …) are left
//! to it.

use serde_json::{Map, Value};

use crate::anthropic as a;
use crate::gemini as g;
use crate::ir::Diagnostics;
use crate::openai_chat as o;
use crate::openai_responses as r;

const CODE: &str = "unknown_field_dropped";

/// Reports each key of `extra` under `path`, except those in `handled`.
fn report(d: &mut Diagnostics, path: &str, extra: &Map<String, Value>, handled: &[&str]) {
    // Report object fields in a stable order regardless of serde_json features.
    let mut keys = extra.keys().collect::<Vec<_>>();
    keys.sort_unstable();
    for key in keys {
        if handled.contains(&key.as_str()) {
            continue;
        }
        let at = if path.is_empty() {
            key.clone()
        } else {
            format!("{path}.{key}")
        };
        d.push(CODE, at, "not carried over by the conversion");
    }
}

/// Fields of an OpenAI Chat request that conversion drops.
pub(super) fn openai_chat(req: &o::ChatCompletionRequest, d: &mut Diagnostics) {
    report(
        d,
        "",
        &req.extra,
        &["audio", "modalities", "web_search_options", "prediction"],
    );
    if let Some(s) = &req.stream_options {
        // `include_usage` is the gateway's to set.
        report(d, "stream_options", &s.extra, &["include_usage"]);
    }
    for (mi, m) in req.messages.iter().enumerate() {
        let path = format!("messages[{mi}]");
        let (extra, content) = match m {
            o::Message::System(s) | o::Message::Developer(s) => (&s.extra, Some(&s.content)),
            o::Message::User(u) => (&u.extra, Some(&u.content)),
            o::Message::Assistant(a) => {
                for (ti, tc) in a.tool_calls.as_ref().into_iter().flatten().enumerate() {
                    if let o::ToolCall::Function {
                        function, extra, ..
                    } = tc
                    {
                        let p = format!("{path}.tool_calls[{ti}]");
                        report(d, &p, extra, &[]);
                        report(d, &format!("{p}.function"), &function.extra, &[]);
                    }
                }
                (&a.extra, a.content.as_ref())
            }
            o::Message::Tool(t) => (&t.extra, Some(&t.content)),
            o::Message::Function(f) => (&f.extra, None),
            o::Message::Other(_) => continue,
        };
        report(d, &path, extra, &[]);
        if let Some(o::Content::Parts(parts)) = content {
            for (pi, p) in parts.iter().enumerate() {
                let at = format!("{path}.content[{pi}]");
                match p {
                    o::ContentPart::Text { extra, .. } | o::ContentPart::Refusal { extra, .. } => {
                        report(d, &at, extra, &[]);
                    }
                    o::ContentPart::ImageUrl { image_url, extra } => {
                        report(d, &at, extra, &[]);
                        report(d, &format!("{at}.image_url"), &image_url.extra, &[]);
                    }
                    o::ContentPart::InputAudio { extra, .. } => report(d, &at, extra, &[]),
                    o::ContentPart::File { file, extra } => {
                        report(d, &at, extra, &[]);
                        report(d, &format!("{at}.file"), &file.extra, &[]);
                    }
                    o::ContentPart::Other(_) => {}
                }
            }
        }
    }
    for (i, t) in req.tools.iter().flatten().enumerate() {
        if let o::Tool::Function { function, extra } = t {
            report(d, &format!("tools[{i}]"), extra, &[]);
            report(d, &format!("tools[{i}].function"), &function.extra, &[]);
        }
    }
    if let Some(o::ResponseFormat::JsonSchema { json_schema, extra }) = &req.response_format {
        report(d, "response_format", extra, &[]);
        report(d, "response_format.json_schema", &json_schema.extra, &[]);
    }
}

/// Fields of an Anthropic Messages request that conversion drops.
pub(super) fn anthropic(req: &a::MessagesRequest, d: &mut Diagnostics) {
    report(d, "", &req.extra, &[]);
    if let Some(m) = &req.metadata {
        report(d, "metadata", &m.extra, &[]);
    }
    if let Some(c) = &req.output_config {
        report(d, "output_config", &c.extra, &[]);
    }
    for (mi, m) in req.messages.iter().enumerate() {
        let body = match m {
            a::Message::User(b) | a::Message::Assistant(b) | a::Message::System(b) => b,
            a::Message::Other(_) => continue,
        };
        let path = format!("messages[{mi}]");
        report(d, &path, &body.extra, &[]);
        if let a::Content::Blocks(blocks) = &body.content {
            for (bi, b) in blocks.iter().enumerate() {
                let at = format!("{path}.content[{bi}]");
                let extra = match b {
                    a::ContentBlock::Text(t) => &t.extra,
                    a::ContentBlock::Image(i) => &i.extra,
                    a::ContentBlock::Document(x) => &x.extra,
                    a::ContentBlock::ToolUse(t) | a::ContentBlock::ServerToolUse(t) => &t.extra,
                    a::ContentBlock::ToolResult(t) => &t.extra,
                    a::ContentBlock::Thinking(t) => &t.extra,
                    a::ContentBlock::RedactedThinking(t) => &t.extra,
                    a::ContentBlock::Other(_) => continue,
                };
                report(d, &at, extra, &[]);
            }
        }
    }
    for (i, t) in req.tools.iter().flatten().enumerate() {
        if let a::Tool::Custom(c) = t {
            report(d, &format!("tools[{i}]"), &c.extra, &[]);
        }
    }
}

/// Fields of an OpenAI Responses request that conversion drops.
pub(super) fn openai_responses(req: &r::ResponsesRequest, d: &mut Diagnostics) {
    report(d, "", &req.extra, &["background", "include"]);
    if let Some(x) = &req.reasoning {
        report(d, "reasoning", &x.extra, &[]);
    }
    if let Some(x) = &req.text {
        report(d, "text", &x.extra, &[]);
    }
    if let Some(r::Input::Items(items)) = &req.input {
        for (i, item) in items.iter().enumerate() {
            let at = format!("input[{i}]");
            let extra = match item {
                r::InputItem::Message(m) | r::InputItem::Item(r::Item::Message(m)) => {
                    // `type: message`, `id`, `status` are modelled; the
                    // rest would be lost.
                    &m.extra
                }
                r::InputItem::Item(r::Item::FunctionCall(c)) => &c.extra,
                r::InputItem::Item(
                    r::Item::FunctionCallOutput(o) | r::Item::CustomToolCallOutput(o),
                ) => &o.extra,
                r::InputItem::Item(r::Item::CustomToolCall(c)) => &c.extra,
                r::InputItem::Item(r::Item::Reasoning(x)) => &x.extra,
                r::InputItem::Item(r::Item::Other(_)) => continue,
            };
            report(d, &at, extra, &[]);
        }
    }
    for (i, t) in req.tools.iter().flatten().enumerate() {
        if let r::Tool::Function(f) = t {
            report(d, &format!("tools[{i}]"), &f.extra, &[]);
        }
    }
}

/// Fields of a Gemini request that conversion drops.
pub(super) fn gemini(req: &g::GenerateContentRequest, d: &mut Diagnostics) {
    report(d, "", &req.extra, &[]);
    if let Some(c) = &req.generation_config {
        report(d, "generationConfig", &c.extra, &[]);
        if let Some(t) = &c.thinking_config {
            report(d, "generationConfig.thinkingConfig", &t.extra, &[]);
        }
    }
    if let Some(c) = &req.system_instruction {
        report(d, "systemInstruction", &c.extra, &[]);
    }
    for (ci, c) in req.contents.iter().enumerate() {
        let path = format!("contents[{ci}]");
        report(d, &path, &c.extra, &[]);
        for (pi, p) in c.parts.iter().flatten().enumerate() {
            // Unknown part kinds are refused by the decoder; these two
            // settings it reads past.
            let at = format!("{path}.parts[{pi}]");
            for key in p.extra.keys() {
                if matches!(key.as_str(), "videoMetadata" | "mediaResolution") {
                    d.push(
                        CODE,
                        format!("{at}.{key}"),
                        "not carried over by the conversion",
                    );
                }
            }
            if let Some(fc) = &p.function_call {
                report(d, &format!("{at}.functionCall"), &fc.extra, &[]);
            }
            if let Some(fr) = &p.function_response {
                report(d, &format!("{at}.functionResponse"), &fr.extra, &[]);
            }
        }
    }
    for (ti, t) in req.tools.iter().flatten().enumerate() {
        for (fi, f) in t.function_declarations.iter().flatten().enumerate() {
            report(
                d,
                &format!("tools[{ti}].functionDeclarations[{fi}]"),
                &f.extra,
                &[],
            );
        }
    }
    if let Some(tc) = &req.tool_config {
        report(d, "toolConfig", &tc.extra, &[]);
        if let Some(f) = &tc.function_calling_config {
            report(d, "toolConfig.functionCallingConfig", &f.extra, &[]);
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn codes(d: &Diagnostics) -> Vec<String> {
        d.0.iter()
            .filter(|x| x.code == CODE)
            .map(|x| x.path.clone())
            .collect()
    }

    #[test]
    fn chat_reports_each_place() {
        let req: o::ChatCompletionRequest = serde_json::from_value(serde_json::json!({
            "model": "m",
            "logit_bias": {"1": 2},
            "audio": {"voice": "x"},
            "stream_options": {"include_usage": true, "include_obfuscation": false},
            "messages": [
                {"role": "user", "name": "u", "content": [
                    {"type": "text", "text": "hi", "cache_control": {"type": "ephemeral"}}
                ]},
                {"role": "assistant", "content": "x", "annotations": [],
                 "tool_calls": [{"id": "c", "type": "function",
                                 "function": {"name": "f", "arguments": "{}", "x": 1}}]}
            ],
            "tools": [{"type": "function", "function": {"name": "f", "x_flag": true}}]
        }))
        .unwrap();
        let mut d = Diagnostics::default();
        openai_chat(&req, &mut d);
        let mut got = codes(&d);
        got.sort();
        assert_eq!(
            got,
            [
                "logit_bias",
                "messages[0].content[0].cache_control",
                "messages[1].annotations",
                "messages[1].tool_calls[0].function.x",
                "stream_options.include_obfuscation",
                "tools[0].function.x_flag",
            ]
        );
    }

    #[test]
    fn anthropic_and_gemini_report_too() {
        let req: a::MessagesRequest = serde_json::from_value(serde_json::json!({
            "model": "m", "max_tokens": 5, "container": "c1",
            "messages": [{"role": "user", "content": [{"type": "text", "text": "x", "citations_x": 1}]}],
            "tools": [{"name": "f", "input_schema": {}, "defer_loading": true}]
        }))
        .unwrap();
        let mut d = Diagnostics::default();
        anthropic(&req, &mut d);
        let mut got = codes(&d);
        got.sort();
        assert_eq!(
            got,
            [
                "container",
                "messages[0].content[0].citations_x",
                "tools[0].defer_loading"
            ]
        );

        let req: g::GenerateContentRequest = serde_json::from_value(serde_json::json!({
            "contents": [{"role": "user", "parts": [{"text": "x", "mediaResolution": "LOW"}]}],
            "generationConfig": {"seed": 3, "thinkingConfig": {"x": 1}},
            "labels": {"a": "b"}
        }))
        .unwrap();
        let mut d = Diagnostics::default();
        gemini(&req, &mut d);
        let mut got = codes(&d);
        got.sort();
        assert_eq!(
            got,
            [
                "contents[0].parts[0].mediaResolution",
                "generationConfig.seed",
                "generationConfig.thinkingConfig.x",
                "labels"
            ]
        );
    }
}
