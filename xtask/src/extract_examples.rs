//! `cargo xtask extract-examples`: turn official examples into test
//! fixtures for fastllm-protocol.
//!
//! Sources:
//! - OpenAI: examples embedded in the OpenAPI spec;
//! - Anthropic: schema examples in the SDK's bundled OpenAPI spec, plus the
//!   SDK's recorded SSE streams (`tests/lib/streaming/fixtures`, Apache-2.0).
//!
//! The generated files live under
//! `crates/protocol/tests/fixtures/<suite>/official/` and are
//! committed, so tests do not need the (gitignored) spec snapshot. Re-run
//! after refreshing the specs; `git diff` then shows what upstream changed.

use std::fmt::Write as _;
use std::path::Path;

use anyhow::{Context, Result};
use serde_json::Value;

const SPEC: &str = "reference/official/openai/openapi.json";
const OUT: &str = "crates/protocol/tests/fixtures/openai_chat/official";

const ANTHROPIC_SPEC: &str = "reference/official/anthropic/openapi.json";
const ANTHROPIC_STREAMS: &str =
    "reference/official/anthropic-sdk-python/tests/lib/streaming/fixtures";
const ANTHROPIC_OUT: &str = "crates/protocol/tests/fixtures/anthropic/official";

const RESPONSES_OUT: &str = "crates/protocol/tests/fixtures/openai_responses/official";

pub(crate) fn run(root: &Path) -> Result<()> {
    openai(root)?;
    openai_responses(root)?;
    anthropic(root)
}

fn openai(root: &Path) -> Result<()> {
    let spec_path = root.join(SPEC);
    let doc: Value =
        serde_json::from_str(&std::fs::read_to_string(&spec_path).with_context(|| {
            format!(
                "reading {} (run scripts/fetch-official-specs.sh first)",
                spec_path.display()
            )
        })?)?;
    let out = root.join(OUT);
    if out.exists() {
        std::fs::remove_dir_all(&out)?;
    }
    std::fs::create_dir_all(&out)?;

    let mut written = Vec::new();
    let mut write = |name: String, body: String| -> Result<()> {
        std::fs::write(out.join(&name), body)?;
        written.push(name);
        Ok(())
    };

    let op = doc
        .pointer("/paths/~1chat~1completions/post")
        .context("spec has no POST /chat/completions")?;

    if let Some(ex) = op.pointer("/requestBody/content/application~1json/example") {
        write("request_body_example.json".into(), pretty(ex)?)?;
    }

    let examples = op
        .pointer("/x-oaiMeta/examples")
        .and_then(Value::as_array)
        .context("no x-oaiMeta.examples on POST /chat/completions")?;
    for ex in examples {
        let title = ex
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("untitled");
        let slug = slug(title);
        if let Some(body) = ex
            .pointer("/request/curl")
            .and_then(Value::as_str)
            .and_then(curl_body)
        {
            let v: Value = serde_json::from_str(body)
                .with_context(|| format!("example `{title}`: curl body is not JSON"))?;
            write(format!("{slug}.request.json"), pretty(&v)?)?;
        }
        if let Some(resp) = ex.get("response").and_then(Value::as_str) {
            let resp = resp.trim();
            if resp.starts_with("data:") {
                write(format!("{slug}.response.jsonl"), sse_to_jsonl(resp)?)?;
            } else {
                let v: Value = serde_json::from_str(resp)
                    .with_context(|| format!("example `{title}`: response is not JSON"))?;
                write(format!("{slug}.response.json"), pretty(&v)?)?;
            }
        }
    }

    let schemas = doc
        .pointer("/components/schemas")
        .context("no components.schemas")?;
    if let Some(ex) = schemas
        .pointer("/CreateChatCompletionResponse/x-oaiMeta/example")
        .and_then(Value::as_str)
    {
        let v: Value = serde_json::from_str(ex)?;
        write("object_chat_completion.response.json".into(), pretty(&v)?)?;
    }
    if let Some(list) = schemas
        .pointer("/CreateChatCompletionStreamResponse/examples")
        .and_then(Value::as_array)
    {
        let mut jsonl = String::new();
        for v in list {
            let _ = writeln!(jsonl, "{}", serde_json::to_string(v)?);
        }
        write("object_chat_completion_chunk.response.jsonl".into(), jsonl)?;
    }

    written.sort();
    eprintln!("wrote {} fixtures to {OUT}:", written.len());
    for w in &written {
        eprintln!("  {w}");
    }
    Ok(())
}

fn pretty(v: &Value) -> Result<String> {
    Ok(serde_json::to_string_pretty(v)? + "\n")
}

/// Extracts the JSON body from `curl ... -d '<body>'`.
fn curl_body(curl: &str) -> Option<&str> {
    let start = curl.find("-d '")? + 4;
    let end = curl.rfind('\'')?;
    (end > start).then(|| &curl[start..end])
}

/// Converts an SSE transcript to one JSON payload per line, dropping
/// `[DONE]` and elisions such as `....` used in docs.
fn sse_to_jsonl(sse: &str) -> Result<String> {
    let mut out = String::new();
    for line in sse.lines() {
        let Some(data) = line.trim().strip_prefix("data:") else {
            continue;
        };
        let data = data.trim();
        if data == "[DONE]" || data.is_empty() {
            continue;
        }
        let v: Value =
            serde_json::from_str(data).with_context(|| format!("SSE line is not JSON: {data}"))?;
        let _ = writeln!(out, "{}", serde_json::to_string(&v)?);
    }
    Ok(out)
}

fn slug(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.ends_with('_') {
            out.push('_');
        }
    }
    out.trim_matches('_').to_owned()
}

fn anthropic(root: &Path) -> Result<()> {
    let spec_path = root.join(ANTHROPIC_SPEC);
    let doc: Value =
        serde_json::from_str(&std::fs::read_to_string(&spec_path).with_context(|| {
            format!(
                "reading {} (run scripts/fetch-official-specs.sh first)",
                spec_path.display()
            )
        })?)?;
    let out = root.join(ANTHROPIC_OUT);
    if out.exists() {
        std::fs::remove_dir_all(&out)?;
    }
    std::fs::create_dir_all(&out)?;
    let mut written = Vec::new();

    let schemas = doc
        .pointer("/components/schemas")
        .context("no components.schemas")?;
    for (schema, name) in [
        ("CreateMessageParams", "schema_example.request.json"),
        ("Message", "schema_example.response.json"),
    ] {
        let ex = schemas
            .get(schema)
            .and_then(|s| s.get("example").or_else(|| s.get("examples")));
        let ex = match ex {
            Some(Value::Array(list)) => list.first(),
            other => other,
        };
        if let Some(v) = ex {
            std::fs::write(out.join(name), pretty(v)?)?;
            written.push(name.to_owned());
        }
    }

    let streams = root.join(ANTHROPIC_STREAMS);
    let mut files: Vec<_> = std::fs::read_dir(&streams)
        .with_context(|| format!("reading {}", streams.display()))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|e| e == "txt"))
        .collect();
    files.sort();
    for f in files {
        let stem = f.file_stem().and_then(|s| s.to_str()).unwrap_or("stream");
        let stem = stem.strip_suffix("_response").unwrap_or(stem);
        let name = format!("sdk_{stem}.events.jsonl");
        std::fs::write(
            out.join(&name),
            sse_to_jsonl(&std::fs::read_to_string(&f)?)?,
        )?;
        written.push(name);
    }

    written.sort();
    eprintln!("wrote {} fixtures to {ANTHROPIC_OUT}:", written.len());
    for w in &written {
        eprintln!("  {w}");
    }
    Ok(())
}

/// Responses API: the operation's request/response examples, plus the
/// example payload the spec gives for each stream event type.
fn openai_responses(root: &Path) -> Result<()> {
    let spec_path = root.join(SPEC);
    let doc: Value =
        serde_json::from_str(&std::fs::read_to_string(&spec_path).with_context(|| {
            format!(
                "reading {} (run scripts/fetch-official-specs.sh first)",
                spec_path.display()
            )
        })?)?;
    let out = root.join(RESPONSES_OUT);
    if out.exists() {
        std::fs::remove_dir_all(&out)?;
    }
    std::fs::create_dir_all(&out)?;
    let mut written = Vec::new();
    let mut write = |name: String, body: String| -> Result<()> {
        std::fs::write(out.join(&name), body)?;
        written.push(name);
        Ok(())
    };

    let op = doc
        .pointer("/paths/~1responses/post")
        .context("spec has no POST /responses")?;
    if let Some(ex) = op.pointer("/requestBody/content/application~1json/example") {
        write("request_body_example.json".into(), pretty(ex)?)?;
    }
    for ex in op
        .pointer("/x-oaiMeta/examples")
        .and_then(Value::as_array)
        .context("no x-oaiMeta.examples on POST /responses")?
    {
        let title = ex
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("untitled");
        let slug = slug(title);
        if let Some(body) = ex
            .pointer("/request/curl")
            .and_then(Value::as_str)
            .and_then(curl_body)
        {
            let v: Value = serde_json::from_str(body)
                .with_context(|| format!("example `{title}`: curl body is not JSON"))?;
            write(format!("{slug}.request.json"), pretty(&v)?)?;
        }
        if let Some(resp) = ex.get("response").and_then(Value::as_str) {
            let resp = resp.trim();
            if resp.starts_with("event:") || resp.starts_with("data:") {
                write(format!("{slug}.events.jsonl"), sse_to_jsonl(resp)?)?;
            } else {
                let v: Value = serde_json::from_str(resp)
                    .with_context(|| format!("example `{title}`: response is not JSON"))?;
                write(format!("{slug}.response.json"), pretty(&v)?)?;
            }
        }
    }

    // One example per stream event type.
    let schemas = doc
        .pointer("/components/schemas")
        .context("no components.schemas")?;
    let events = schemas
        .pointer("/ResponseStreamEvent/anyOf")
        .or_else(|| schemas.pointer("/ResponseStreamEvent/oneOf"))
        .and_then(Value::as_array)
        .context("no ResponseStreamEvent union")?;
    let mut jsonl = String::new();
    for e in events {
        let Some(name) = e
            .get("$ref")
            .and_then(Value::as_str)
            .and_then(|r| r.rsplit('/').next())
        else {
            continue;
        };
        if let Some(ex) = schemas
            .pointer(&format!("/{name}/x-oaiMeta/example"))
            .and_then(Value::as_str)
        {
            let v: Value =
                serde_json::from_str(ex).with_context(|| format!("{name}: example is not JSON"))?;
            let _ = writeln!(jsonl, "{}", serde_json::to_string(&v)?);
        }
    }
    write("event_examples.events.jsonl".into(), jsonl)?;

    written.sort();
    eprintln!("wrote {} fixtures to {RESPONSES_OUT}:", written.len());
    for w in &written {
        eprintln!("  {w}");
    }
    Ok(())
}
