//! Normalizes reviewed supplier snapshots without network access.
use std::collections::BTreeMap;

use anyhow::{Context, Result, ensure};
use serde_json::{Map, Value, json};

type Object = Map<String, Value>;
fn source_identity(id: &str) -> (&str, &str) {
    match id {
        "openrouter" => ("OpenRouter", "supplier"),
        "vercel" => ("Vercel AI Gateway", "supplier"),
        "azure" => ("Azure OpenAI", "supplier"),
        "vertex" => ("Google Cloud Vertex AI", "supplier"),
        "bedrock" => ("Amazon Bedrock", "supplier"),
        "basellm" => ("BaseLLM", "evidence"),
        "gemini_image" => ("Gemini API", "official"),
        "openai_realtime" => ("OpenAI Realtime API", "official"),
        _ => (id, "supplier"),
    }
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}

fn amount(value: &Value, multiplier: f64) -> Option<String> {
    let number = value
        .as_f64()
        .or_else(|| value.as_str()?.parse::<f64>().ok())?
        * multiplier;
    if !number.is_finite() || number < 0.0 {
        return None;
    }
    if number > 0.0 && number < 1e-12 {
        return Some(number.to_string());
    }
    Some(
        format!("{number:.12}")
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_owned(),
    )
}

fn append(
    rates: &mut Vec<Value>,
    kind: &str,
    value: &Value,
    unit: &str,
    multiplier: f64,
    conditions: &Object,
) {
    if let Some(amount) = amount(value, multiplier) {
        rates.push(json!({
            "kind": kind, "currency": "USD", "amount": amount, "unit": unit,
            "conditions": conditions,
        }));
    }
}

fn scoped(conditions: &Object, field: &str, value: &Value) -> Object {
    let mut scope = conditions.clone();
    if !value.is_null() {
        scope.insert(field.into(), value.clone());
    }
    scope
}

fn token_field(supplier: &str, field: &str) -> Option<&'static str> {
    match (supplier, field) {
        ("openrouter", "prompt") | ("vercel", "input") => Some("input"),
        ("openrouter", "completion") | ("vercel", "output") => Some("output"),
        (_, "input_cache_read") => Some("cacheRead"),
        (_, "input_cache_write") => Some("cacheWrite"),
        (_, "input_cache_write_1h") => Some("cacheWrite1h"),
        ("openrouter", "internal_reasoning") => Some("reasoning"),
        ("vercel", "audio_input_token_cost") => Some("audioInput"),
        ("vercel", "audio_output_token_cost") => Some("audioOutput"),
        _ => None,
    }
}

fn extra_unit(supplier: &str, field: &str) -> Option<(&'static str, &'static str)> {
    match (supplier, field) {
        (_, "request") => Some(("request", "request")),
        ("vercel", "image") => Some(("image", "image")),
        ("openrouter", "web_search") => Some(("webSearch", "search")),
        ("vercel", "transcription_duration_cost_per_second") => Some(("transcription", "s")),
        ("vercel", "speech_input_character_cost") => Some(("speechInput", "char")),
        ("vercel", "speech_output_cost_per_second") => Some(("speechOutput", "s")),
        ("vercel", "realtime_session_duration_cost_per_second") => Some(("realtime", "s")),
        ("vercel", "realtime_client_message_cost") => Some(("clientMessage", "message")),
        _ => None,
    }
}

fn variant_field(field: &str) -> Option<(&'static str, &'static str, &'static str)> {
    match field {
        "image_dimension_quality_pricing" => Some(("image", "cost", "image")),
        "video_duration_pricing" => Some(("video", "cost_per_second", "s")),
        "transcription_option_pricing" => Some(("transcription", "cost_per_second", "s")),
        _ => None,
    }
}

#[derive(Default)]
struct Rates {
    prices: Vec<Value>,
    details: Vec<Value>,
}

impl Rates {
    fn detail(&mut self, field: &str, value: &Value, conditions: &Object) {
        self.details
            .push(json!({"kind":field, "value":value, "conditions":conditions}));
    }

    fn gateway(&mut self, supplier: &str, prices: &Object, conditions: &Object) {
        let request_only = supplier == "openrouter"
            && prices
                .get("request")
                .and_then(|v| amount(v, 1.0))
                .is_some_and(|n| n != "0")
            && !prices.iter().any(|(key, value)| {
                token_field(supplier, key).is_some() && amount(value, 1.0).is_some_and(|n| n != "0")
            });
        for (field, value) in prices {
            if let Some(kind) = token_field(supplier, field) {
                if !request_only {
                    append(&mut self.prices, kind, value, "MTok", 1e6, conditions);
                }
            } else if let Some((kind, unit)) = extra_unit(supplier, field) {
                append(&mut self.prices, kind, value, unit, 1.0, conditions);
            } else if let Some((kind, tiers)) = field
                .strip_suffix("_tiers")
                .and_then(|key| token_field(supplier, key))
                .zip(value.as_array())
            {
                for entry in tiers {
                    let scope = scoped(
                        &scoped(conditions, "min_tokens", &entry["min"]),
                        "max_tokens_exclusive",
                        &entry["max"],
                    );
                    append(&mut self.prices, kind, &entry["cost"], "MTok", 1e6, &scope);
                }
            } else {
                self.nested(supplier, field, value, conditions);
            }
        }
    }

    fn nested(&mut self, supplier: &str, field: &str, value: &Value, conditions: &Object) {
        match field {
            "regional" | "service_tiers" if value.is_object() => {
                let scope_key = if field == "regional" {
                    "region"
                } else {
                    "tier"
                };
                for (name, entry) in value.as_object().into_iter().flatten() {
                    if let Some(prices) = entry.as_object() {
                        self.gateway(
                            supplier,
                            prices,
                            &scoped(conditions, scope_key, &json!(name)),
                        );
                    }
                }
            }
            "fast" | "long_context" if value.is_object() => {
                let mut prices = value.as_object().cloned().unwrap_or_default();
                let scope = if field == "fast" {
                    scoped(conditions, "tier", &json!("Fast"))
                } else {
                    scoped(
                        conditions,
                        "min_tokens",
                        &prices.remove("threshold").unwrap_or(Value::Null),
                    )
                };
                self.gateway(supplier, &prices, &scope);
            }
            "overrides" if value.is_array() => {
                for entry in value
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_object)
                {
                    let mut prices = entry.clone();
                    let mut scope = conditions.clone();
                    for key in [
                        "min_prompt_tokens",
                        "max_prompt_tokens",
                        "utc_days",
                        "utc_start",
                        "utc_end",
                    ] {
                        if let Some(value) = prices.remove(key) {
                            scope.insert(key.into(), value);
                        }
                    }
                    self.gateway(supplier, &prices, &scope);
                }
            }
            "video_token_pricing" if supplier == "vercel" && value["tiers"].is_array() => {
                for entry in value["tiers"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_object)
                {
                    let mut scope = conditions.clone();
                    scope.extend(
                        entry
                            .iter()
                            .filter(|(key, _)| {
                                !matches!(key.as_str(), "with_video_input" | "no_video_input")
                            })
                            .map(|(k, v)| (k.clone(), v.clone())),
                    );
                    for (with_video, key) in [(true, "with_video_input"), (false, "no_video_input")]
                    {
                        if let Some(input) = entry.get(key) {
                            append(
                                &mut self.prices,
                                "video",
                                &input["cost_per_million_tokens"],
                                "MTok",
                                1.0,
                                &scoped(&scope, "video_input", &json!(with_video)),
                            );
                        }
                    }
                }
                if !value["notes"].is_null() {
                    self.detail("video", &value["notes"], conditions);
                }
            }
            _ => {
                if let Some(((kind, cost, unit), entries)) =
                    variant_field(field).zip(value.as_array())
                {
                    for entry in entries.iter().filter_map(Value::as_object) {
                        let mut scope = conditions.clone();
                        scope.extend(
                            entry
                                .iter()
                                .filter(|(key, _)| key.as_str() != cost)
                                .map(|(key, value)| (key.clone(), value.clone())),
                        );
                        if let Some(raw) = entry.get(cost) {
                            append(&mut self.prices, kind, raw, unit, 1.0, &scope);
                        }
                    }
                } else {
                    self.detail(field, value, conditions);
                }
            }
        }
    }
}

fn token_column(direction: &str, label: &str) -> Option<&'static str> {
    let words = direction
        .split(|c: char| !c.is_ascii_alphanumeric())
        .map(str::to_ascii_lowercase)
        .collect::<Vec<_>>();
    let input = words
        .iter()
        .any(|s| matches!(s.as_str(), "input" | "inp" | "inpt"));
    let output = words
        .iter()
        .any(|s| matches!(s.as_str(), "output" | "out" | "outp" | "outpt" | "opt"));
    if output {
        return (!input).then_some("output");
    }
    let context = format!("{direction} {label}")
        .to_ascii_lowercase()
        .replace(['-', '_'], " ");
    if context.contains("1h cache write") || context.contains("1h batch cache write") {
        Some("cacheWrite1h")
    } else if context.contains("cache write") || context.contains("cache creation") {
        Some("cacheWrite")
    } else if context.contains("cache read")
        || context.contains("cache hit")
        || words
            .iter()
            .any(|s| matches!(s.as_str(), "cached" | "cchd" | "cd"))
    {
        Some("cacheRead")
    } else {
        input.then_some("input")
    }
}

fn azure(row: &Value) -> (Option<String>, Value) {
    let name = text(&row["name"]);
    let unit = text(&row["unit"]);
    let token_meter = name
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|word| word.eq_ignore_ascii_case("tokens") || word.eq_ignore_ascii_case("token"));
    let name_lower = name.to_ascii_lowercase();
    let kind = if !token_meter {
        "meter"
    } else if name_lower.contains(" cdwr12h ") {
        "cacheWrite12h"
    } else if name_lower.contains(" cd wr ") {
        "cacheWrite"
    } else {
        token_column(name, "").unwrap_or("meter")
    };
    let (unit, factor) = match (token_meter, unit) {
        (true, "1K") => ("MTok", 1e3),
        (true, "1M") => ("MTok", 1.0),
        _ => (unit, 1.0),
    };
    let label = text(&row["sku_label"]);
    let group_label = label
        .split_whitespace()
        .filter(|word| {
            !matches!(
                word.to_ascii_lowercase().as_str(),
                "input"
                    | "inp"
                    | "inpt"
                    | "output"
                    | "out"
                    | "outp"
                    | "outpt"
                    | "opt"
                    | "cached"
                    | "cchd"
                    | "cd"
                    | "cdwr12h"
            ) && !(kind == "cacheWrite" && word.eq_ignore_ascii_case("wr"))
        })
        .collect::<Vec<_>>()
        .join(" ");
    let key = text(&row["sku"])
        .split_once('/')
        .filter(|_| kind != "meter" && !group_label.is_empty() && group_label != label)
        .map(|(product, _)| {
            json!([product, row["region"], group_label.to_ascii_lowercase()]).to_string()
        });
    let mut rates = Vec::new();
    let mut conditions = Object::from_iter([
        ("region".into(), row["region"].clone()),
        ("meter".into(), row["name"].clone()),
    ]);
    if row["tier_minimum_units"]
        .as_f64()
        .is_some_and(|amount| amount > 0.0)
    {
        conditions.insert("begin".into(), row["tier_minimum_units"].clone());
    }
    append(&mut rates, kind, &row["price"], unit, factor, &conditions);
    for standard in &mut rates {
        standard["source_sku"] = row["sku"].clone();
        standard["source_meter"] = row["meter"].clone();
        standard["source_unit"] = row["unit"].clone();
        standard["source_amount"] = row["price"].clone();
        if let Some(product) = row.get("source_product") {
            standard["source_product"] = product.clone();
        }
    }
    let model = if key.is_some() {
        group_label.as_str()
    } else {
        label
    };
    (key, json!({"model":model,"rates":rates}))
}

fn vertex_amount<'a>(column: &str, value: &'a str) -> Option<(String, f64, &'a str)> {
    let basis = column.to_ascii_lowercase().replace(',', "");
    let factor = if basis.contains("/1m tokens") || basis.contains("/1000000 tokens") {
        1.0
    } else if basis.contains("/1k tokens") || basis.contains("/1000 tokens") {
        1e3
    } else {
        return None;
    };
    let mut words = value.trim().strip_prefix('$')?.split_whitespace();
    let number = words.next()?.replace(',', "");
    let footnote = words.next().unwrap_or_default();
    if words.next().is_some() || !footnote.chars().all(|c| matches!(c, '*' | '†' | '‡')) {
        return None;
    }
    Some((number, factor, footnote))
}

fn vertex(row: &Value) -> (Option<String>, Value) {
    let mut scope = row["conditions"].as_object().cloned().unwrap_or_default();
    let token_type = scope
        .remove("Token Type")
        .or_else(|| scope.remove("Token type"));
    let modality = row["type"]
        .as_str()
        .or_else(|| token_type.as_ref().and_then(Value::as_str))
        .unwrap_or_default();
    let tabs = row["tabs"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect::<Vec<_>>()
        .join(" · ");
    let key = json!([row["page"], row["section"], row["model_label"], tabs, scope]).to_string();
    let mut rates = Vec::new();
    scope.insert("tabs".into(), json!(tabs));
    if !modality.is_empty() {
        scope.insert("modality".into(), json!(modality));
    }
    for item in row["prices"].as_array().into_iter().flatten() {
        let column = text(&item["column"]);
        let value = text(&item["value"]);
        let kind = match modality {
            "Cache tokens" if vertex_amount(column, value).is_some() => "cacheRead",
            "5m Batch Write" => "cacheWrite",
            "Inputk" => "input",
            "" => "price",
            _ => token_column(modality, column).unwrap_or(modality),
        };
        let mut conditions = scoped(&scope, "column", &item["column"]);
        if let Some((number, factor, footnote)) = vertex_amount(column, value) {
            if !footnote.is_empty() {
                conditions.insert("footnote".into(), json!(footnote));
            }
            if let Some(amount) = amount(&json!(number), factor) {
                rates.push(json!({"kind":kind,"currency":"USD","amount":amount,"unit":"MTok","conditions":conditions,"source_text":value}));
                continue;
            }
        }
        rates.push(json!({"kind":kind,"text":value,"conditions":conditions}));
    }
    (
        Some(key),
        json!({"model":row["model_label"],"page":row["page"],"section":row["section"],"rates":rates}),
    )
}

fn bedrock_meter(usage: &str) -> Option<(&'static str, &str)> {
    usage
        .split(|c: char| !c.is_ascii_alphanumeric())
        .find_map(|word| {
            let kind = match word.to_ascii_lowercase().as_str() {
                "cachereadinputtokencount" => "cacheRead",
                "cachewrite1hinputtokencount" => "cacheWrite1h",
                "cachewriteinputtokencount" => "cacheWrite",
                "inputtokencount" => "input",
                "outputtokencount" => "output",
                _ => return None,
            };
            Some((kind, word))
        })
}

fn quote(supplier: &str, row: &Value) -> Result<(Option<String>, Value)> {
    match supplier {
        "azure" => Ok(azure(row)),
        "vertex" => Ok(vertex(row)),
        "bedrock" => {
            let mut rates = Vec::new();
            let source_unit = text(&row["unit"]);
            let (unit, factor) = match source_unit.to_ascii_lowercase().as_str() {
                "1k tokens" => ("MTok", 1e3),
                "1m tokens" => ("MTok", 1.0),
                _ => (source_unit, 1.0),
            };
            let usage = text(&row["usage"]);
            let meter = bedrock_meter(usage);
            let kind = if unit == "MTok" {
                meter
                    .map(|(kind, _)| kind)
                    .or_else(|| token_column(usage, ""))
                    .unwrap_or("meter")
            } else {
                "meter"
            };
            let conditions = ["region", "usage", "tier", "begin", "end"]
                .into_iter()
                .filter_map(|key| row.get(key).map(|value| (key.into(), value.clone())))
                .collect();
            append(&mut rates, kind, &row["price"], unit, factor, &conditions);
            for rate in &mut rates {
                rate["source_unit"] = row["unit"].clone();
                rate["source_amount"] = row["price"].clone();
                rate["source_sku"] = row["sku"].clone();
                rate["source_meter"] = row["meter"].clone();
            }
            let variant = if let Some((_, field)) = meter {
                usage.replacen(field, "", 1)
            } else {
                usage
                    .replace("-cache-read-", "-")
                    .replace("-cache-write-", "-")
                    .replace("-input-", "-")
                    .replace("-output-", "-")
            };
            let key = (kind != "meter" && usage != variant).then(|| {
                json!([row["model_label"], row["region"], row["tier"], variant]).to_string()
            });
            Ok((key, json!({"model":row["model_label"],"rates":rates})))
        }
        "basellm" | "gemini_image" | "openai_realtime" => {
            let mut rates = Vec::new();
            for (kind, value) in row["pricing"]
                .as_object()
                .context("missing supplier pricing")?
            {
                if supplier == "basellm" {
                    rates.push(json!({"kind":kind,"value":value,"conditions":{}}));
                } else {
                    let conditions = scoped(&Object::new(), "modality", &row["modality"]);
                    append(
                        &mut rates,
                        kind,
                        value,
                        text(&row["unit"]),
                        1.0,
                        &conditions,
                    );
                }
            }
            if supplier == "basellm" {
                Ok((
                    None,
                    json!({"model":row["model"],"provider":row["provider"],"changed_fields":row["changed_fields"],"rates":[],"source_details":rates}),
                ))
            } else {
                Ok((None, json!({"model":row["model"],"rates":rates})))
            }
        }
        _ if row["rates"].is_array() => Ok((None, row.clone())),
        _ => {
            let mut rates = Rates::default();
            rates.gateway(
                supplier,
                row["pricing"]
                    .as_object()
                    .context("missing gateway pricing")?,
                &Object::new(),
            );
            Ok((
                None,
                json!({"model":row["model"],"type":row["type"],"top_provider":row["top_provider"],"model_metadata":row["model_metadata"],"rates":rates.prices,"source_details":rates.details}),
            ))
        }
    }
}

fn contains(value: &Value, wanted: &str) -> bool {
    value
        .as_array()
        .is_some_and(|entries| entries.iter().any(|item| item.as_str() == Some(wanted)))
}

fn capabilities(meta: &Value, rates: &[Value]) -> Vec<&'static str> {
    let inputs = meta
        .pointer("/architecture/input_modalities")
        .unwrap_or(&meta["modalities"]["input"]);
    let outputs = meta
        .pointer("/architecture/output_modalities")
        .unwrap_or(&meta["modalities"]["output"]);
    let tags = &meta["tags"];
    let params = &meta["supported_parameters"];
    [
        (
            "vision",
            contains(inputs, "image") || contains(tags, "vision"),
        ),
        (
            "tools",
            contains(params, "tools") || contains(tags, "tool-use") || meta["tool_call"] == true,
        ),
        (
            "reasoning",
            contains(params, "reasoning")
                || contains(tags, "reasoning")
                || meta["reasoning"] == true,
        ),
        (
            "json",
            contains(params, "structured_outputs")
                || contains(tags, "structured-output")
                || meta["structured_output"] == true,
        ),
        (
            "cache",
            contains(tags, "explicit-caching")
                || rates.iter().any(|r| {
                    matches!(
                        text(&r["kind"]),
                        "cacheRead" | "cacheWrite" | "cacheWrite1h" | "cacheWrite12h"
                    )
                }),
        ),
        (
            "search",
            contains(tags, "web-search") || rates.iter().any(|r| r["kind"] == "webSearch"),
        ),
        ("pdf", contains(inputs, "pdf")),
        (
            "audio",
            contains(inputs, "audio") || contains(outputs, "audio"),
        ),
        (
            "video",
            contains(inputs, "video") || contains(outputs, "video"),
        ),
    ]
    .into_iter()
    .filter_map(|(name, present)| present.then_some(name))
    .collect()
}

fn model_key(label: &str) -> String {
    label
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '.')
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

fn cloud_model_key(supplier: &str, label: &str) -> String {
    if supplier == "vertex" {
        return vertex_model_key(label);
    }
    let mut key = model_key(label);
    if supplier == "azure" {
        for suffix in [
            "datazone", "dzone", "dzn", "regional", "regnl", "global", "glbl", "dz", "gl",
        ] {
            if key.ends_with(suffix) {
                key.truncate(key.len() - suffix.len());
                break;
            }
        }
        if key.ends_with("batch") {
            key.truncate(key.len() - "batch".len());
        }
    }
    key
}

fn vertex_model_key(label: &str) -> String {
    let label = label.trim().to_ascii_lowercase();
    let mut base = label.as_str();
    for marker in ["starting ", "through "] {
        if let Some((name, date)) = base.split_once(marker) {
            let year = date
                .trim_end_matches([')', '*', ' '])
                .split_whitespace()
                .last();
            if year.is_some_and(|year| year.len() == 4 && year.bytes().all(|b| b.is_ascii_digit()))
            {
                base = name;
                break;
            }
        }
    }
    base = base.trim_end_matches(['(', '*', ' ']);
    if let Some((name, footnote)) = base.rsplit_once(" [")
        && let Some(number) = footnote.strip_suffix(']')
        && !number.is_empty()
        && number.bytes().all(|b| b.is_ascii_digit())
    {
        base = name;
    }
    if let Some((name, alias)) = base.split_once(" (nano banana")
        && alias.ends_with(')')
    {
        base = name;
    }
    model_key(base)
}

fn vertex_capabilities(section: &str, rates: &[Value]) -> Vec<&'static str> {
    let mut caps = match section {
        "Nano Banana" => vec!["imageGeneration"],
        "Veo" => vec!["video"],
        "Lyria"
        | "Gemini 3.5 Transcribe"
        | "Gemini Transcribe 1"
        | "Gemini 3.8 TTS"
        | "Gemini 3.5 Live Translate" => vec!["audio"],
        "MultiModal Embeddings" | "Embedding costs" => vec!["embedding"],
        "Context Cache Storage price for Explicit Caching" => vec!["cache"],
        _ => Vec::new(),
    };
    for rate in rates {
        if section == "Imagen" {
            let conditions = &rate["conditions"];
            if text(&conditions["Input"])
                .to_ascii_lowercase()
                .contains("image")
            {
                caps.push("vision");
            }
            if text(&conditions["Output"]).eq_ignore_ascii_case("image") {
                caps.push("imageGeneration");
            }
        }
        let modality = text(&rate["conditions"]["modality"]).to_ascii_lowercase();
        for modality in modality.split(|c: char| !c.is_ascii_alphanumeric()) {
            match modality {
                "audio" | "speech" => caps.push("audio"),
                "video" => caps.push("video"),
                "image" | "images" if rate["kind"] == "input" => caps.push("vision"),
                "image" | "images" if rate["kind"] == "output" => caps.push("imageGeneration"),
                "pdf" if rate["kind"] == "input" => caps.push("pdf"),
                "reasoning" if rate["kind"] == "output" => caps.push("reasoning"),
                _ => {}
            }
        }
    }
    caps
}

fn release_date(model: &Value) -> Option<&str> {
    model["release_date"]
        .as_str()
        .filter(|date| super::is_date(date))
}

fn common_release_date<'a>(models: &[&'a Value]) -> Option<&'a str> {
    let date = release_date(models.first()?)?;
    models
        .iter()
        .all(|model| release_date(model) == Some(date))
        .then_some(date)
}

fn gateway_release_date<'a>(models_dev: &'a Value, model: &str) -> Option<&'a str> {
    let (maker, model) = model.split_once('/')?;
    let provider = match maker {
        "mistralai" => "mistral",
        "x-ai" => "xai",
        "qwen" => "alibaba",
        "z-ai" | "zai" => "zhipuai",
        provider if is_model_maker(provider) => provider,
        _ => return None,
    };
    let models = &models_dev[provider]["models"];
    // Batch changes the tariff for the same model, not its release date.
    let base = model
        .strip_suffix(":batch")
        .or_else(|| model.strip_suffix("-batch"))
        .unwrap_or(model);
    release_date(&models[model])
        .or_else(|| release_date(&models[base]))
        .or_else(|| {
            // Anthropic's API spells the version with a hyphen where
            // gateways use a dot, e.g. claude-opus-4.7.
            (provider == "anthropic")
                .then(|| release_date(&models[base.replace('.', "-")]))
                .flatten()
        })
}

fn is_model_maker(provider: &str) -> bool {
    super::DATE_SOURCES.contains(&provider)
        && !matches!(provider, "amazon-bedrock" | "google-vertex")
}

pub(super) fn normalize(
    snapshot: &Value,
    metadata: [&Value; 2],
    models_dev: &Value,
    litellm: &Value,
) -> Result<Object> {
    ensure!(
        snapshot["schema"] == 1,
        "invalid raw supplier snapshot schema"
    );
    let source_data = snapshot["sources"]
        .as_object()
        .context("missing supplier sources")?;
    let mut official_models = BTreeMap::<_, Vec<_>>::new();
    for &provider in super::DATE_SOURCES
        .iter()
        .filter(|provider| is_model_maker(provider))
    {
        for (id, model) in models_dev[provider]["models"]
            .as_object()
            .into_iter()
            .flatten()
        {
            let name = model_key(text(&model["name"]));
            let key = model_key(id);
            if !name.is_empty() && name != key {
                official_models.entry(name).or_default().push(model);
            }
            official_models.entry(key).or_default().push(model);
        }
    }
    let mut vertex_models = BTreeMap::<_, Vec<_>>::new();
    for (id, model) in litellm.as_object().into_iter().flatten() {
        let provider = text(&model["litellm_provider"]);
        if provider == "vertex_ai" || provider.starts_with("vertex_ai-") {
            let key = model_key(id.strip_prefix("vertex_ai/").unwrap_or(id));
            vertex_models.entry(key).or_default().push(model);
        }
    }
    let mut sources = Object::new();
    for (id, source) in source_data {
        let id = id.as_str();
        ensure!(
            matches!(text(&source["status"]), "current" | "stale" | "unavailable"),
            "invalid {id} status"
        );
        let rows = source["quotes"]
            .as_array()
            .with_context(|| format!("missing {id} quotes"))?;
        let mut grouped = BTreeMap::new();
        let mut quotes = Vec::<Value>::new();
        for row in rows {
            let (group, mut quotation) = quote(id, row)?;
            ensure!(!text(&quotation["model"]).is_empty(), "missing {id} model");
            if let Some(date) = release_date(row) {
                quotation["release_date"] = json!(date);
            }
            let Some(index) = group.as_ref().and_then(|key| grouped.get(key).copied()) else {
                if let Some(key) = group {
                    grouped.insert(key, quotes.len());
                }
                quotes.push(quotation);
                continue;
            };
            let stored: &mut Value = &mut quotes[index];
            if stored.get("release_date").is_none()
                && let Some(date) = release_date(&quotation)
            {
                stored["release_date"] = json!(date);
            }
            if let (Some(rates), Some(more)) = (
                stored["rates"].as_array_mut(),
                quotation["rates"].as_array_mut(),
            ) {
                rates.append(more);
            }
        }
        let catalog = match id {
            "openrouter" => metadata[0],
            "vercel" => metadata[1],
            _ => &Value::Null,
        };
        let models: BTreeMap<_, _> = catalog["data"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|model| Some((model["id"].as_str()?, model)))
            .collect();
        let providers: &[&str] = match id {
            "bedrock" => &["amazon-bedrock"],
            "vertex" => &["google-vertex", "google-vertex-anthropic"],
            "azure" => &["azure"],
            _ => &[],
        };
        let mut cloud_models = BTreeMap::<String, Vec<&Value>>::new();
        for provider in providers {
            if let Some(models) = models_dev[provider]["models"].as_object() {
                for (key, model) in models {
                    let mut aliases = [model_key(key), model_key(text(&model["name"]))];
                    if aliases[0] == aliases[1] {
                        aliases[1].clear();
                    }
                    for alias in aliases.into_iter().filter(|key| !key.is_empty()) {
                        cloud_models.entry(alias).or_default().push(model);
                    }
                }
            }
        }
        for quotation in &mut quotes {
            let rates = quotation["rates"]
                .as_array()
                .context("normalized quote has no rates")?;
            ensure!(
                !rates.is_empty()
                    || quotation["source_details"]
                        .as_array()
                        .is_some_and(|details| !details.is_empty()),
                "empty {id} quotation for {}",
                text(&quotation["model"])
            );
            let label = text(&quotation["model"]);
            let meta = models
                .get(label)
                .copied()
                .unwrap_or(&quotation["model_metadata"]);
            let mut caps = capabilities(meta, rates);
            let key = cloud_model_key(id, label);
            let maker_date = match id {
                "openrouter" | "vercel" => gateway_release_date(models_dev, label),
                "bedrock" | "vertex" | "azure" => official_models
                    .get(&key)
                    .and_then(|models| common_release_date(models)),
                _ => None,
            };
            let date = maker_date
                .or_else(|| release_date(quotation))
                .or_else(|| {
                    cloud_models
                        .get(&key)
                        .and_then(|models| common_release_date(models))
                })
                .or_else(|| release_date(meta))
                .or_else(|| release_date(&models_dev[id]["models"][label]))
                .map(str::to_owned);
            if id == "vertex" {
                caps.extend(vertex_capabilities(text(&quotation["section"]), rates));
                if let Some(candidates) = vertex_models.get(&key) {
                    caps.extend(super::CAPABILITIES.iter().filter_map(|(cap, flag)| {
                        candidates
                            .iter()
                            .all(|model| model[*flag] == true)
                            .then_some(*cap)
                    }));
                    for (mode, cap) in [
                        ("embedding", "embedding"),
                        ("image_generation", "imageGeneration"),
                        ("video_generation", "video"),
                        ("audio_speech", "audio"),
                    ] {
                        if candidates.iter().all(|model| model["mode"] == mode) {
                            caps.push(cap);
                        }
                    }
                }
            }
            if let Some(candidates) = cloud_models.get(&key) {
                let mut common = capabilities(candidates[0], rates);
                for candidate in &candidates[1..] {
                    let supported = capabilities(candidate, rates);
                    common.retain(|cap| supported.contains(cap));
                }
                caps.extend(common);
                if id == "azure"
                    && let [candidate] = candidates.as_slice()
                    && let Some(name) = candidate["name"].as_str()
                    && name != label
                {
                    quotation["source_model"] = json!(label);
                    quotation["model"] = json!(name);
                }
            }
            let mut caps = caps.into_iter().map(str::to_owned).collect::<Vec<_>>();
            caps.extend(
                quotation["capabilities"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(str::to_owned),
            );
            caps.sort_unstable();
            caps.dedup();
            quotation["capabilities"] = json!(caps);
            if let Some(object) = quotation.as_object_mut() {
                object.remove("model_metadata");
            }
            if let Some(date) = date {
                quotation["release_date"] = json!(date);
            }
        }
        let (default_name, default_kind) = source_identity(id);
        let name = source["name"].as_str().unwrap_or(default_name);
        let kind = source["kind"].as_str().unwrap_or(default_kind);
        ensure!(
            matches!(kind, "supplier" | "official" | "evidence"),
            "invalid {id} source kind"
        );
        if kind == "supplier" {
            quotes.sort_by(|a, b| {
                release_date(b).cmp(&release_date(a)).then_with(|| {
                    text(&a["model"])
                        .to_ascii_lowercase()
                        .cmp(&text(&b["model"]).to_ascii_lowercase())
                })
            });
        }
        sources.insert(
            id.into(),
            json!({"id":id,"name":name,"kind":kind,"url":source["url"],"status":source["status"],"quotes":quotes}),
        );
    }
    ensure!(!sources.is_empty(), "no supplier prices found");
    Ok(sources)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn treats_bedrock_and_new_standardized_sources_as_suppliers() -> Result<()> {
        let suppliers = normalize(
            &json!({
                "schema": 1,
                "sources": {
                    "bedrock": {"status": "current", "quotes": [{
                        "model_label": "Example model", "price": "0.0022", "unit": "1K tokens",
                        "usage": "USE1-example-output-tokens", "region": "us-east-1",
                    }]},
                    "partner": {"name": "Partner AI", "kind": "supplier", "status": "current", "quotes": [{
                        "model": "partner/example", "rates": [{
                            "kind": "input", "currency": "USD", "amount": "1",
                            "unit": "MTok", "conditions": {},
                        }]
                    }]},
                },
            }),
            [&Value::Null, &Value::Null],
            &Value::Null,
            &Value::Null,
        )?;
        assert_eq!(suppliers["bedrock"]["kind"], "supplier");
        assert_eq!(
            suppliers["bedrock"]["quotes"][0]["rates"][0]["amount"],
            "2.2"
        );
        assert_eq!(suppliers["partner"]["name"], "Partner AI");
        assert_eq!(suppliers["partner"]["quotes"][0]["rates"][0]["amount"], "1");
        Ok(())
    }

    #[test]
    fn preserves_tariff_conditions_and_distinguishes_metadata() -> Result<()> {
        let suppliers = normalize(
            &json!({
                "schema": 1,
                "sources": {
                    "openrouter": {"status": "current", "quotes": [{
                        "model": "example/model",
                        "pricing": {
                            "prompt": "0.000004",
                            "overrides": [{
                                "prompt": "0.000002", "utc_days": ["saturday"], "utc_start": 100, "utc_end": 400,
                            }],
                            "image": "0.1",
                        }
                    }]},
                },
            }),
            [&Value::Null, &Value::Null],
            &Value::Null,
            &Value::Null,
        )?;
        let quote = &suppliers["openrouter"]["quotes"][0];
        let rates = quote["rates"].as_array().context("missing rates")?;
        assert_eq!(rates.len(), 2);
        assert!(
            rates
                .iter()
                .any(|rate| rate["conditions"]["utc_start"] == 100
                    && rate["conditions"]["utc_days"][0] == "saturday"
                    && rate["amount"] == "2")
        );
        assert_eq!(quote["source_details"][0]["kind"], "image");
        Ok(())
    }

    #[test]
    fn puts_cloud_token_meters_in_the_shared_columns() -> Result<()> {
        let suppliers = normalize(
            &json!({
                "schema": 1,
                "sources": {
                    "bedrock": {"status": "current", "quotes": [
                        {"model_label":"Claude Example","price":"3","unit":"1M tokens","region":"us-east-1","usage":"USE1-MP:USE1_InputTokenCount_Global-Units"},
                        {"model_label":"Claude Example","price":"6","unit":"1M tokens","region":"us-east-1","usage":"USE1-MP:USE1_CacheWrite1hInputTokenCount_Global-Units"},
                    ]},
                    "azure": {"status": "current", "quotes": [
                        {"sku":"product/1", "sku_label":"GPT 5 outpt Glbl","name":"GPT 5 outpt Glbl 1M Tokens","price":"10","unit":"1M"},
                        {"sku":"product/2", "sku_label":"GPT 5 CdWr12h Glbl","name":"GPT 5 CdWr12h Glbl 1M Tokens","price":"4","unit":"1M"},
                    ]},
                    "vertex": {"status": "current", "quotes": [
                        {"model_label":"Example", "conditions":{"Token type":"Cache write"},"prices":[{"column":"Price (/1M tokens)","value":"$12.50"}]},
                        {"model_label":"Example", "conditions":{"Token type":"Cached input (read)"},"prices":[{"column":"Price (/1M tokens)","value":"$1.25"}]},
                    ]},
                },
            }),
            [&Value::Null, &Value::Null],
            &json!({
                "azure": {"models":{"gpt-5":{"name":"GPT-5", "reasoning":true}}},
                "amazon-bedrock":{"models":{"anthropic.example":{"name":"Claude Example", "modalities":{"input":["image"]}}}},
            }),
            &Value::Null,
        )?;
        let bedrock = &suppliers["bedrock"]["quotes"][0];
        assert_eq!(bedrock["capabilities"], json!(["cache", "vision"]));
        assert_eq!(bedrock["rates"][0]["kind"], "input");
        assert_eq!(bedrock["rates"][1]["kind"], "cacheWrite1h");
        let azure = &suppliers["azure"]["quotes"][0];
        assert_eq!(azure["model"], "GPT-5");
        assert_eq!(azure["source_model"], "GPT 5 Glbl");
        assert_eq!(azure["capabilities"], json!(["cache", "reasoning"]));
        assert_eq!(azure["rates"][0]["kind"], "output");
        assert_eq!(azure["rates"][1]["kind"], "cacheWrite12h");
        let vertex = &suppliers["vertex"]["quotes"][0];
        assert_eq!(vertex["rates"][0]["kind"], "cacheWrite");
        assert_eq!(vertex["rates"][1]["kind"], "cacheRead");
        Ok(())
    }

    #[test]
    fn vertex_capabilities_follow_model_metadata_and_published_modalities() -> Result<()> {
        let sources = normalize(
            &json!({"schema": 1, "sources": {"vertex": {"status": "current", "quotes": [
                {"model_label": "Gemini 3.8 Flash* through December 31, 2026", "type": "Input (text, image, video)", "prices": [{"column": "Price /1M tokens", "value":"$1"}]},
                {"model_label": "Gemini 3.8 Flash Cyber", "type": "Input text", "prices": [{"column": "Price /1M tokens", "value":"$1"}]},
                {"model_label": "Imagen 4", "section":"Imagen", "conditions":{"Input":"Text prompt","Output":"Image"}, "prices": [{"column": "Price per image", "value":"$0.04"}]},
                {"model_label": "Gemini 2.5 Flash", "type":"Input text", "prices": [{"column": "Price /1M tokens", "value":"$0.30"}]},
            ]}}}),
            [&Value::Null, &Value::Null],
            &json!({"google-vertex": {"models":{"gemini-3.8-flash":{"name":"Gemini 3.8 Flash","tool_call":true}}}}),
            &json!({"gemini-2.5-flash":{"litellm_provider":"vertex_ai-language-models","supports_pdf_input":true}}),
        )?;
        let quotes: BTreeMap<_, _> = sources["vertex"]["quotes"]
            .as_array()
            .context("missing Vertex quotes")?
            .iter()
            .map(|quote| (text(&quote["model"]), &quote["capabilities"]))
            .collect();
        assert_eq!(
            quotes["Gemini 3.8 Flash* through December 31, 2026"],
            &json!(["tools", "video", "vision"])
        );
        assert_eq!(quotes["Gemini 3.8 Flash Cyber"], &json!([]));
        assert_eq!(quotes["Imagen 4"], &json!(["imageGeneration"]));
        assert_eq!(quotes["Gemini 2.5 Flash"], &json!(["pdf"]));
        Ok(())
    }

    #[test]
    fn orders_gateway_quotes_by_known_release_date_and_ignores_listing_timestamps() -> Result<()> {
        let sources = normalize(
            &json!({"schema": 1, "sources": {"openrouter": {"status": "current", "quotes": [
                {"model":"openai/undated", "pricing":{"prompt":"0.000001"}},
                {"model":"openai/older", "pricing":{"prompt":"0.000002"}},
                {"model":"anthropic/claude-opus-4.7", "pricing":{"prompt":"0.000003"}},
                {"model":"google/known:batch", "pricing":{"prompt":"0.000004"}},
                {"model":"google/missing:batch", "pricing":{"prompt":"0.000004"}},
            ]}}}),
            [
                &json!({"data":[{"id":"openai/undated","created": 1790000000}]}),
                &Value::Null,
            ],
            &json!({
                "openrouter":{"models":{
                    "openai/older":{"release_date":"2025-05-01"},
                    "anthropic/claude-opus-4.7":{"release_date":"2026-04-16"},
                }},
                "anthropic":{"models":{"claude-opus-4-7":{"release_date":"2026-04-14"}}},
                "google":{"models":{"known":{"release_date":"2026-12-15"}}},
            }),
            &Value::Null,
        )?;
        let quotes = sources["openrouter"]["quotes"]
            .as_array()
            .context("missing OpenRouter quotes")?;
        assert_eq!(quotes[0]["model"], "google/known:batch");
        assert_eq!(quotes[0]["release_date"], "2026-12-15");
        assert_eq!(quotes[1]["model"], "anthropic/claude-opus-4.7");
        assert_eq!(quotes[1]["release_date"], "2026-04-14");
        assert_eq!(quotes[2]["release_date"], "2025-05-01");
        assert_eq!(quotes[3]["model"], "google/missing:batch");
        assert!(quotes[3].get("release_date").is_none());
        assert!(quotes[4].get("release_date").is_none());
        Ok(())
    }
}
