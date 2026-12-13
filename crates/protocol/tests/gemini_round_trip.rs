//! Round-trip tests for the Gemini wire types.
//!
//! Gemini publishes no machine-readable examples: the discovery document
//! has none, and the google-genai SDK tests use synthetic payloads. These
//! fixtures are hand-written from the documented wire shapes; field names
//! and enum values are separately verified against the discovery document
//! by `cargo xtask check-specs`.

#![allow(clippy::unwrap_used)]

use std::path::{Path, PathBuf};

use fastllm_protocol::gemini::{
    BlockReason, CountTokensRequest, ErrorResponse, FinishReason, FunctionCallingMode,
    GenerateContentRequest, GenerateContentResponse, ServiceTier, ThinkingLevel,
};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

fn dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/gemini")
}

fn load(name: &str) -> String {
    std::fs::read_to_string(dir().join(name)).unwrap()
}

#[track_caller]
fn round_trip<T: DeserializeOwned + Serialize>(name: &str, json: &str) -> T {
    let original: Value = serde_json::from_str(json).unwrap();
    let typed: T =
        serde_json::from_str(json).unwrap_or_else(|e| panic!("{name}: does not parse: {e}"));
    let back = serde_json::to_value(&typed).unwrap();
    assert_eq!(
        back,
        original,
        "{name}: round trip changed the payload\n--- original\n{}\n--- after\n{}",
        serde_json::to_string_pretty(&original).unwrap(),
        serde_json::to_string_pretty(&back).unwrap()
    );
    typed
}

#[track_caller]
fn file<T: DeserializeOwned + Serialize>(name: &str) -> T {
    round_trip(name, &load(name))
}

#[test]
fn request_full() {
    let req: GenerateContentRequest = file("request_full.json");
    assert_eq!(
        req.system_instruction.as_ref().unwrap().text(),
        "You are terse."
    );
    assert_eq!(req.service_tier, Some(ServiceTier::Flex));
    assert_eq!(req.cached_content.as_deref(), Some("cachedContents/abc123"));
    assert_eq!(
        req.safety_settings.as_ref().unwrap()[0]["threshold"],
        "BLOCK_NONE"
    );

    let user = &req.contents[0];
    assert_eq!(user.role.as_deref(), Some("user"));
    let parts = user.parts.as_ref().unwrap();
    assert_eq!(
        parts[1].inline_data.as_ref().unwrap().mime_type,
        "image/png"
    );
    assert!(parts[2].file_data.is_some());
    assert!(
        parts[2].extra.contains_key("videoMetadata"),
        "part metadata passes through"
    );

    let model = req.contents[1].parts.as_ref().unwrap();
    assert_eq!(model[0].thought, Some(true));
    assert_eq!(
        req.contents[1].text(),
        "",
        "thought text is excluded from text()"
    );
    let call = model[1].function_call.as_ref().unwrap();
    assert_eq!(
        (call.name.as_str(), call.id.as_deref()),
        ("get_weather", Some("call_01"))
    );
    assert_eq!(call.args.as_ref().unwrap()["city"], "Paris");
    assert_eq!(
        model[1].thought_signature.as_deref(),
        Some("CiQB0e2Kb7Zf"),
        "signature kept verbatim"
    );

    let resp = req.contents[2].parts.as_ref().unwrap()[0]
        .function_response
        .as_ref()
        .unwrap();
    assert_eq!(resp.response.as_ref().unwrap()["temp"], 15);

    let tools = req.tools.as_deref().unwrap();
    let decls = tools[0].function_declarations.as_deref().unwrap();
    assert_eq!(decls[0].name, "get_weather");
    assert!(decls[1].parameters_json_schema.is_some());
    assert!(
        tools[1].extra.contains_key("googleSearch"),
        "built-in tools pass through"
    );

    let fcc = req.tool_config.unwrap().function_calling_config.unwrap();
    assert_eq!(fcc.mode, Some(FunctionCallingMode::Any));
    assert_eq!(fcc.allowed_function_names.unwrap(), ["get_weather"]);

    let gc = req.generation_config.unwrap();
    assert_eq!(
        gc.temperature.unwrap().to_string(),
        "1",
        "integer form preserved"
    );
    assert_eq!(
        (gc.top_k, gc.max_output_tokens, gc.candidate_count),
        (Some(40), Some(8192), Some(1))
    );
    let tc = gc.thinking_config.unwrap();
    assert_eq!(
        (tc.include_thoughts, tc.thinking_budget),
        (Some(true), Some(-1))
    );
    assert!(gc.extra.contains_key("seed"));
}

#[test]
fn request_unknown_shapes_are_preserved() {
    let req: GenerateContentRequest = file("request_unknown_shapes.json");
    assert!(req.contents[0].role.is_none(), "role may be omitted");
    assert_eq!(req.contents[1].role.as_deref(), Some("critic"));
    assert!(
        req.contents[1].parts.as_ref().unwrap()[0]
            .extra
            .contains_key("hologram")
    );
    let level = req
        .generation_config
        .unwrap()
        .thinking_config
        .unwrap()
        .thinking_level;
    assert_eq!(level, Some(ThinkingLevel::Other("LUDICROUS".into())));
    let mode = req
        .tool_config
        .unwrap()
        .function_calling_config
        .unwrap()
        .mode;
    assert_eq!(mode, Some(FunctionCallingMode::Other("SOMETIMES".into())));
    assert_eq!(req.service_tier, Some(ServiceTier::Other("turbo".into())));
    assert!(req.extra.contains_key("brandNewParam"));
}

#[test]
fn response_usage_and_thoughts() {
    let resp: GenerateContentResponse = file("response_function_call.json");
    let c = &resp.candidates.as_ref().unwrap()[0];
    assert_eq!(c.finish_reason, Some(FinishReason::Stop));
    assert!(c.extra.contains_key("safetyRatings"));
    let u = resp.usage_metadata.unwrap();
    assert_eq!(u.prompt_token_count, Some(1200));
    assert_eq!(u.cached_content_token_count, Some(1000));
    assert_eq!(u.thoughts_token_count, Some(100));
    assert_eq!(u.service_tier, Some(ServiceTier::Flex));
    assert_eq!(u.prompt_tokens_details.unwrap().len(), 2);
}

#[test]
fn response_blocked_prompt() {
    let resp: GenerateContentResponse = file("response_blocked.json");
    assert!(resp.candidates.is_none());
    assert_eq!(
        resp.prompt_feedback.unwrap().block_reason,
        Some(BlockReason::Safety)
    );
}

#[test]
fn stream_chunks() {
    let chunks: Vec<GenerateContentResponse> = load("stream_chunks.jsonl")
        .lines()
        .filter(|l| !l.trim().is_empty())
        .enumerate()
        .map(|(i, l)| round_trip(&format!("stream_chunks.jsonl:{}", i + 1), l))
        .collect();
    let finish = |i: usize| {
        chunks[i].candidates.as_ref().unwrap()[0]
            .finish_reason
            .clone()
    };
    assert_eq!(finish(0), None, "no finish reason before the last chunk");
    assert_eq!(finish(2), Some(FinishReason::Stop));
    assert_eq!(
        chunks[2]
            .usage_metadata
            .as_ref()
            .unwrap()
            .thoughts_token_count,
        Some(20)
    );
    assert_eq!(
        finish(3),
        Some(FinishReason::Other("BRAND_NEW_REASON".into()))
    );
    // The API's own OTHER value is distinct from unknown values.
    assert_eq!(finish(4), Some(FinishReason::OtherReason));
    assert!(chunks[4].candidates.as_ref().unwrap()[0].content.is_none());
}

#[test]
fn error_envelope() {
    let e: ErrorResponse = file("error.json");
    assert_eq!(e.error.code, 429);
    assert_eq!(e.error.status.as_deref(), Some("RESOURCE_EXHAUSTED"));
    assert_eq!(e.error.details.as_ref().unwrap()[0]["retryDelay"], "30s");
}

#[test]
fn count_tokens_wraps_full_request() {
    let r: CountTokensRequest = file("count_tokens.json");
    assert!(r.contents.is_none());
    assert_eq!(
        r.generate_content_request.unwrap().model.as_deref(),
        Some("models/gemini-3.5-flash")
    );
}
