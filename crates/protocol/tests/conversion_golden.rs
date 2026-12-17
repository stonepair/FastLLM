//! Recorded-fixture conversion tests: every request, response and stream
//! under `tests/fixtures` is converted into each of the other protocols,
//! and the result is compared with a golden file under `tests/golden`.
//!
//! The targeted tests elsewhere check what a conversion must do; these
//! catch everything else a change does to the output: a field that moved,
//! a diagnostic that appeared, a stream event that went missing. When a
//! change is intended, regenerate the golden files and review their diff:
//!
//! ```text
//! UPDATE_GOLDEN=1 cargo test -p fastllm-protocol --test conversion_golden
//! ```
//!
//! A golden file holds, per target protocol, either the converted output
//! and the diagnostics it raised, or the reason it could not convert.

#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use fastllm_protocol::convert::{
    anthropic as ca, gemini as cg, openai_chat as co, openai_responses as cr,
};
use fastllm_protocol::ir::{Diagnostics, Event, Request, Response, Unconvertible};
use fastllm_protocol::relay::Protocol;
use fastllm_protocol::{anthropic as a, gemini as g, openai_chat as o, openai_responses as r};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

const ALL: [Protocol; 4] = [
    Protocol::OpenAiChat,
    Protocol::OpenAiResponses,
    Protocol::Anthropic,
    Protocol::Gemini,
];

/// The model name the client asked for, and the upstream's.
const CLIENT_MODEL: &str = "client-model";
const UPSTREAM_MODEL: &str = "upstream-model";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Request,
    Response,
    Stream,
}

/// A recorded payload: which protocol it is in and what it is.
struct Fixture {
    path: PathBuf,
    protocol: Protocol,
    kind: Kind,
}

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests")
}

fn dir_name(p: Protocol) -> &'static str {
    match p {
        Protocol::OpenAiChat => "openai_chat",
        Protocol::OpenAiResponses => "openai_responses",
        Protocol::Anthropic => "anthropic",
        Protocol::OpenAiEmbeddings | Protocol::Rerank => unreachable!("conversation fixtures"),
        Protocol::Gemini => "gemini",
    }
}

/// What a fixture holds, from its name; `None` for files that are not
/// conversation payloads (errors, token counts).
fn kind_of(name: &str) -> Option<Kind> {
    if name.ends_with(".jsonl") {
        return Some(Kind::Stream);
    }
    let stem = name.strip_suffix(".json")?;
    if stem.starts_with("error") || stem == "count_tokens" {
        None
    } else if stem.starts_with("request") || stem.ends_with(".request") {
        Some(Kind::Request)
    } else if stem.starts_with("response") || stem.ends_with(".response") {
        Some(Kind::Response)
    } else {
        None
    }
}

fn fixtures() -> Vec<Fixture> {
    let mut out = Vec::new();
    for p in ALL {
        let base = root().join("fixtures").join(dir_name(p));
        for dir in [base.clone(), base.join("official")] {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for e in entries {
                let path = e.unwrap().path();
                let name = path.file_name().unwrap().to_string_lossy().into_owned();
                // OpenAI's request body schema example is a fragment, not
                // a request anyone sends.
                if name == "request_body_example.json" {
                    continue;
                }
                if let Some(kind) = kind_of(&name) {
                    out.push(Fixture {
                        path,
                        protocol: p,
                        kind,
                    });
                }
            }
        }
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out
}

fn parse<T: DeserializeOwned>(text: &str) -> T {
    serde_json::from_str(text).unwrap()
}

fn to_json(v: impl Serialize) -> Value {
    serde_json::to_value(v).unwrap()
}

fn diagnostics(d: &Diagnostics) -> Value {
    d.0.iter()
        .map(|x| json!({"code": x.code, "path": x.path}))
        .collect()
}

fn converted(out: Result<Value, Unconvertible>, d: &Diagnostics) -> Value {
    match out {
        Ok(v) => json!({"output": v, "diagnostics": diagnostics(d)}),
        Err(e) => json!({"unconvertible": e.reason}),
    }
}

// ---------------------------------------------------------------------------
// Requests
// ---------------------------------------------------------------------------

fn decode_request(
    p: Protocol,
    text: &str,
    target: Protocol,
    d: &mut Diagnostics,
) -> Result<Request, Unconvertible> {
    match p {
        Protocol::Anthropic => ca::decode_request(&parse::<a::MessagesRequest>(text), target, d),
        Protocol::OpenAiChat => {
            co::decode_request(&parse::<o::ChatCompletionRequest>(text), target, d)
        }
        Protocol::OpenAiResponses => {
            cr::decode_request(&parse::<r::ResponsesRequest>(text), target, d)
        }
        // The model and the streaming flag are in Gemini's URL.
        Protocol::OpenAiEmbeddings | Protocol::Rerank => unreachable!("conversation fixtures"),
        Protocol::Gemini => cg::decode_request(
            &parse::<g::GenerateContentRequest>(text),
            CLIENT_MODEL,
            false,
            target,
            d,
        ),
    }
}

fn encode_request(
    ir: &Request,
    to: Protocol,
    source: Protocol,
    d: &mut Diagnostics,
) -> Result<Value, Unconvertible> {
    Ok(match to {
        Protocol::Anthropic => to_json(ca::encode_request(ir, UPSTREAM_MODEL, source, d)?),
        Protocol::OpenAiChat => to_json(co::encode_request(ir, UPSTREAM_MODEL, source, d)?),
        Protocol::OpenAiResponses => to_json(cr::encode_request(ir, UPSTREAM_MODEL, source, d)?),
        Protocol::OpenAiEmbeddings | Protocol::Rerank => unreachable!("conversation fixtures"),
        Protocol::Gemini => to_json(cg::encode_request(ir, source, d)?),
    })
}

fn convert_request(p: Protocol, text: &str, to: Protocol) -> Value {
    let mut d = Diagnostics::default();
    let out = decode_request(p, text, to, &mut d).and_then(|ir| encode_request(&ir, to, p, &mut d));
    converted(out, &d)
}

// ---------------------------------------------------------------------------
// Responses
// ---------------------------------------------------------------------------

fn decode_response(p: Protocol, text: &str, d: &mut Diagnostics) -> Response {
    match p {
        Protocol::Anthropic => ca::decode_response(&parse::<a::MessagesResponse>(text), d),
        Protocol::OpenAiChat => co::decode_response(&parse::<o::ChatCompletionResponse>(text), d),
        Protocol::OpenAiResponses => cr::decode_response(&parse::<r::Response>(text), d),
        Protocol::OpenAiEmbeddings | Protocol::Rerank => unreachable!("conversation fixtures"),
        Protocol::Gemini => cg::decode_response(&parse::<g::GenerateContentResponse>(text), d),
    }
}

fn encode_response(ir: &Response, to: Protocol, d: &mut Diagnostics) -> Value {
    match to {
        Protocol::Anthropic => to_json(ca::encode_response(ir, CLIENT_MODEL, d)),
        Protocol::OpenAiChat => to_json(co::encode_response(ir, CLIENT_MODEL, 0, d)),
        Protocol::OpenAiResponses => to_json(cr::encode_response(ir, CLIENT_MODEL, 0, d)),
        Protocol::OpenAiEmbeddings | Protocol::Rerank => unreachable!("conversation fixtures"),
        Protocol::Gemini => to_json(cg::encode_response(ir, CLIENT_MODEL, d)),
    }
}

/// An upstream response in `p`, as a client speaking `to` gets it.
fn convert_response(p: Protocol, text: &str, to: Protocol) -> Value {
    let mut d = Diagnostics::default();
    let ir = decode_response(p, text, &mut d);
    let out = encode_response(&ir, to, &mut d);
    converted(Ok(out), &d)
}

// ---------------------------------------------------------------------------
// Streams
// ---------------------------------------------------------------------------

enum Decoder {
    Anthropic(ca::StreamDecoder),
    Chat(co::StreamDecoder),
    Responses(cr::StreamDecoder),
    Gemini(cg::StreamDecoder),
}

impl Decoder {
    fn new(p: Protocol) -> Self {
        match p {
            Protocol::Anthropic => Self::Anthropic(ca::StreamDecoder::default()),
            Protocol::OpenAiChat => Self::Chat(co::StreamDecoder::default()),
            Protocol::OpenAiResponses => Self::Responses(cr::StreamDecoder::default()),
            Protocol::OpenAiEmbeddings | Protocol::Rerank => unreachable!("conversation fixtures"),
            Protocol::Gemini => Self::Gemini(cg::StreamDecoder::default()),
        }
    }

    fn decode(&mut self, line: &str, d: &mut Diagnostics) -> Vec<Event> {
        match self {
            Self::Anthropic(x) => x.decode(&parse(line), d),
            Self::Chat(x) => x.decode(&parse(line), d),
            Self::Responses(x) => x.decode(&parse(line), d),
            Self::Gemini(x) => x.decode(&parse(line), d),
        }
    }

    fn finish(&mut self) -> Vec<Event> {
        match self {
            Self::Chat(x) => x.finish(),
            Self::Gemini(x) => x.finish(),
            Self::Anthropic(_) | Self::Responses(_) => Vec::new(),
        }
    }
}

enum Encoder {
    Anthropic(ca::StreamEncoder),
    Chat(co::StreamEncoder),
    Responses(cr::StreamEncoder),
    Gemini(cg::StreamEncoder),
}

impl Encoder {
    fn new(p: Protocol) -> Self {
        match p {
            Protocol::Anthropic => Self::Anthropic(ca::StreamEncoder::new(CLIENT_MODEL)),
            Protocol::OpenAiChat => Self::Chat(co::StreamEncoder::new(CLIENT_MODEL, 0)),
            Protocol::OpenAiResponses => Self::Responses(cr::StreamEncoder::new(CLIENT_MODEL, 0)),
            Protocol::OpenAiEmbeddings | Protocol::Rerank => unreachable!("conversation fixtures"),
            Protocol::Gemini => Self::Gemini(cg::StreamEncoder::new(CLIENT_MODEL)),
        }
    }

    fn encode(&mut self, ev: Event, d: &mut Diagnostics, out: &mut Vec<Value>) {
        match self {
            Self::Anthropic(x) => out.extend(x.encode(ev, d).into_iter().map(to_json)),
            Self::Chat(x) => out.extend(x.encode(ev, d).into_iter().map(to_json)),
            Self::Responses(x) => out.extend(x.encode(ev, d).into_iter().map(to_json)),
            Self::Gemini(x) => out.extend(x.encode(ev, d).into_iter().map(to_json)),
        }
    }

    fn finish(&mut self, out: &mut Vec<Value>) {
        match self {
            Self::Anthropic(x) => out.extend(x.finish().into_iter().map(to_json)),
            Self::Chat(x) => out.extend(x.finish().into_iter().map(to_json)),
            Self::Responses(x) => out.extend(x.finish().into_iter().map(to_json)),
            Self::Gemini(x) => out.extend(x.finish().into_iter().map(to_json)),
        }
    }
}

/// An upstream stream in `p` (one event per line), as the events a client
/// speaking `to` gets.
fn convert_stream(p: Protocol, text: &str, to: Protocol) -> Value {
    let mut d = Diagnostics::default();
    let mut dec = Decoder::new(p);
    let mut enc = Encoder::new(to);
    let mut out = Vec::new();
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        for ev in dec.decode(line, &mut d) {
            enc.encode(ev, &mut d, &mut out);
        }
    }
    for ev in dec.finish() {
        enc.encode(ev, &mut d, &mut out);
    }
    enc.finish(&mut out);
    converted(Ok(Value::Array(out)), &d)
}

// ---------------------------------------------------------------------------
// The check
// ---------------------------------------------------------------------------

fn golden_path(f: &Fixture) -> PathBuf {
    let rel = f.path.strip_prefix(root().join("fixtures")).unwrap();
    let name = rel.to_string_lossy().replace('/', "__");
    let stem = name
        .strip_suffix(".jsonl")
        .or_else(|| name.strip_suffix(".json"))
        .unwrap()
        .to_owned();
    root().join("golden").join(format!("{stem}.json"))
}

fn convert_all(f: &Fixture) -> Value {
    let text = std::fs::read_to_string(&f.path).unwrap();
    let mut per_target = BTreeMap::new();
    for to in ALL.into_iter().filter(|&to| to != f.protocol) {
        let v = match f.kind {
            Kind::Request => convert_request(f.protocol, &text, to),
            Kind::Response => convert_response(f.protocol, &text, to),
            Kind::Stream => convert_stream(f.protocol, &text, to),
        };
        per_target.insert(to.as_str(), v);
    }
    to_json(per_target)
}

#[test]
fn recorded_payloads_convert_as_recorded() {
    let update = std::env::var_os("UPDATE_GOLDEN").is_some();
    let all = fixtures();
    assert!(all.len() > 20, "found only {} fixtures", all.len());
    let mut failures = Vec::new();
    let mut kept = std::collections::HashSet::new();
    for f in &all {
        let mut got = convert_all(f);
        // Keep golden files stable when an SDK enables serde_json's preserve_order.
        got.sort_all_objects();
        let path = golden_path(f);
        kept.insert(path.clone());
        let text = serde_json::to_string_pretty(&got).unwrap() + "\n";
        if update {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, text).unwrap();
            continue;
        }
        let Ok(want) = std::fs::read_to_string(&path) else {
            failures.push(format!("{}: no golden file", path.display()));
            continue;
        };
        if want != text {
            failures.push(first_difference(&path, &want, &text));
        }
    }
    if update {
        // Drop golden files whose fixture is gone.
        for e in std::fs::read_dir(root().join("golden")).unwrap() {
            let p = e.unwrap().path();
            if !kept.contains(&p) {
                std::fs::remove_file(p).unwrap();
            }
        }
        return;
    }
    assert!(
        failures.is_empty(),
        "{} of {} conversions changed (rerun with UPDATE_GOLDEN=1 if intended, then review the diff):\n\n{}",
        failures.len(),
        all.len(),
        failures.join("\n\n")
    );
}

/// Names the golden file and shows the first line that differs.
fn first_difference(path: &Path, want: &str, got: &str) -> String {
    let (n, w, g) = want
        .lines()
        .zip(got.lines())
        .enumerate()
        .find(|(_, (w, g))| w != g)
        .map_or_else(
            || {
                let n = want.lines().count().min(got.lines().count());
                (n, "<end>", "<end>")
            },
            |(n, (w, g))| (n, w, g),
        );
    format!(
        "{} line {}:\n  want: {}\n  got:  {}",
        path.display(),
        n + 1,
        w.trim(),
        g.trim()
    )
}
