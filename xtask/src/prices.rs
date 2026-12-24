//! Generates the website price publication from LiteLLM, Models.dev and
//! reviewed official quotes, including Gemini image token prices.
//!
//! Kept: chat, responses, and supported Gemini speech and text embedding
//! models with input and output prices. Each entry keeps only the fields
//! the catalog reads, plus `price_setter`: whose
//! price it is (the maker's own API, or `bedrock`), and `release_date`
//! when known: from models.dev's `api.json` (MIT) if given, else from a
//! date in the model id (`claude-sonnet-4-5-20250929`), and what the
//! model can do (`capabilities`, `max_input_tokens`, `max_output_tokens`):
//! litellm's `supports_*` flags and limits, models.dev's where litellm says
//! nothing. Names: litellm's bare names
//! (OpenAI, Anthropic, Gemini on Vertex, Bedrock model ids), then the
//! names of vendors' own APIs with their prefix dropped (`dashscope/qwen-max`
//! as `qwen-max`). A vendor's own API wins a name both list. Resellers and clouds that
//! price a model their own way (`azure/`, `openrouter/`, `together_ai/`)
//! are left out: their price is not the vendor's.

use std::path::Path;

use anyhow::{Context, Result, bail};
use fastllm_core::catalog::{
    ComparisonResult, Document, supports_litellm_billing as supports_billing,
};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

pub(crate) mod collect;
mod managed;
pub(crate) use managed::collect_cny_rate;
mod sources;
mod suppliers;

// Only exact provider/model pairs are excluded. Keep the official notice next
// to each exclusion so a replacement or change in policy can be reviewed.
const RETIRED: &[(&str, &str, &str)] = &[
    (
        "dashscope",
        "deepseek-v4-flash",
        "https://www.alibabacloud.com/help/en/model-studio/model-depreciation",
    ),
    (
        "dashscope",
        "deepseek-v4-flash-us",
        "https://www.alibabacloud.com/help/en/model-studio/model-depreciation",
    ),
];

fn retirement_notice(setter: &str, model: &str) -> Option<&'static str> {
    RETIRED.iter().find_map(|&(provider, name, notice)| {
        (provider == setter && name == model).then_some(notice)
    })
}

/// Prefixes of vendors' own APIs, whose names are the vendor's model ids.
const DIRECT: &[&str] = &[
    "gemini",
    "xai",
    "mistral",
    "dashscope",
    "moonshot",
    "zai",
    "minimax",
    "deepseek",
    "volcengine",
    "perplexity",
    "groq",
    "cohere",
];

// Models listed by Moonshot's Responses API with server-side web search.
const MOONSHOT_RESPONSES_MODELS: &[&str] = &["kimi-k3", "kimi-k3.1-pro", "kimi-k3.1-pro-highspeed"];

fn moonshot_responses_model(setter: &str, model: &str) -> bool {
    setter == "moonshot" && MOONSHOT_RESPONSES_MODELS.contains(&model)
}

/// Keep a single gateway price per model. Prefer the maker's API when a
/// reseller publishes an eligible quote under the same Kimi or DeepSeek id.
fn select_gateway_quote(
    rows: &mut std::collections::BTreeMap<String, Value>,
    model: &str,
    quote: Value,
) {
    let first_party = |row: &Value| match row.get("price_setter").and_then(Value::as_str) {
        Some("moonshot") => model.starts_with("kimi-") || model.starts_with("moonshot-"),
        Some("deepseek") => model.starts_with("deepseek-"),
        _ => false,
    };
    match rows.entry(model.to_owned()) {
        std::collections::btree_map::Entry::Vacant(entry) => {
            entry.insert(quote);
        }
        std::collections::btree_map::Entry::Occupied(mut entry)
            if first_party(&quote) && !first_party(entry.get()) =>
        {
            entry.insert(quote);
        }
        _ => {}
    }
}

/// Fields the catalog reads; everything else is dropped.
fn kept(field: &str) -> bool {
    field.contains("cost")
        || matches!(
            field,
            "mode"
                | "litellm_provider"
                | "provider_specific_entry"
                | "web_search_billing_unit"
                | "off_peak_pricing"
        )
}

/// Who sets the prices of a litellm provider, as the catalog names them:
/// the model's maker for its own API, or the cloud reselling it. `None`:
/// not a price list the gateway uses (litellm's own size tiers for
/// together_ai, small hosts).
fn price_setter(litellm_provider: &str) -> Option<&'static str> {
    Some(match litellm_provider {
        "openai" => "openai",
        "anthropic" => "anthropic",
        "gemini" | "vertex_ai-language-models" => "google",
        "bedrock" | "bedrock_converse" => "bedrock",
        "mistral" => "mistral",
        "xai" => "xai",
        "dashscope" => "dashscope",
        "zai" => "zai",
        "moonshot" => "moonshot",
        "deepseek" => "deepseek",
        "minimax" => "minimax",
        "volcengine" => "volcengine",
        "perplexity" => "perplexity",
        "groq" => "groq",
        "cohere" | "cohere_chat" => "cohere",
        "ai21" => "ai21",
        _ => return None,
    })
}

/// Translate LiteLLM's contiguous token ranges into the bundled catalog's
/// base prices and `_above_<N>k_tokens` overrides. Both formats price the
/// whole request at one rate and keep the upper bound in the lower tier.
fn flatten_token_tiers(tiers: &[Value]) -> Option<Map<String, Value>> {
    const INPUT: &str = "input_cost_per_token";
    const OUTPUT: &str = "output_cost_per_token";
    const FIELDS: &[&str] = &[
        INPUT,
        OUTPUT,
        "cache_read_input_token_cost",
        "cache_creation_input_token_cost",
        "output_cost_per_reasoning_token",
    ];
    // Ranges in upstream JSON may spell an integer boundary as 256000.0.
    let boundary = |value: &Value| value.as_f64()?.to_string().parse::<u32>().ok();
    let mut flat = Map::new();
    let mut expected = 0;
    for tier in tiers {
        let [lower, upper] = tier.get("range")?.as_array()?.as_slice() else {
            return None;
        };
        let lower = boundary(lower)?;
        let upper = boundary(upper)?;
        if lower != expected || lower % 1000 != 0 || upper <= lower {
            return None;
        }
        for &field in FIELDS {
            let rate = tier
                .get(field)
                .and_then(|v| v.as_f64().filter(|r| r.is_finite() && *r >= 0.0).map(|_| v));
            let Some(rate) = rate else {
                // An omitted override would inherit the base rate. Require
                // an explicit rate when it exists in the base tier.
                if matches!(field, INPUT | OUTPUT) || flat.contains_key(field) {
                    return None;
                }
                continue;
            };
            let name = if lower == 0 {
                field.to_owned()
            } else {
                format!("{field}_above_{}k_tokens", lower / 1000)
            };
            flat.insert(name, rate.clone());
        }
        expected = upper;
    }
    (!flat.is_empty()).then_some(flat)
}

/// models.dev providers whose dates are the maker's own, tried first.
const DATE_SOURCES: &[&str] = &[
    "openai",
    "anthropic",
    "google",
    "deepseek",
    "xai",
    "mistral",
    "alibaba",
    "moonshotai",
    "zhipuai",
    "minimax",
    "cohere",
    "perplexity",
    "amazon-bedrock",
    "google-vertex",
];

/// Release dates by model id from models.dev's `api.json`: providers
/// in [`DATE_SOURCES`] first, then any other that lists the id.
fn release_dates(text: &str) -> Result<std::collections::HashMap<String, String>> {
    let all: Map<String, Value> =
        serde_json::from_str(text).context("not models.dev's api.json")?;
    let mut order: Vec<&String> = DATE_SOURCES
        .iter()
        .filter_map(|p| all.get_key_value(*p).map(|(k, _)| k))
        .collect();
    order.extend(all.keys().filter(|k| !DATE_SOURCES.contains(&k.as_str())));
    let mut out = std::collections::HashMap::new();
    for p in order {
        let Some(models) = all[p].get("models").and_then(Value::as_object) else {
            continue;
        };
        for (id, m) in models {
            if let Some(d) = m
                .get("release_date")
                .and_then(Value::as_str)
                .filter(|d| is_date(d))
            {
                out.entry(id.clone()).or_insert_with(|| d.to_owned());
            }
        }
    }
    Ok(out)
}

/// What the catalog lists a model as able to do, in display order, with
/// the litellm flag that says so. `cache` is also true of a model with a
/// cache price.
const CAPABILITIES: &[(&str, &str)] = &[
    ("vision", "supports_vision"),
    ("tools", "supports_function_calling"),
    ("reasoning", "supports_reasoning"),
    ("json", "supports_response_schema"),
    ("cache", "supports_prompt_caching"),
    ("search", "supports_web_search"),
    ("pdf", "supports_pdf_input"),
    ("audio", "supports_audio_input"),
    ("video", "supports_video_input"),
];

/// Models by id from models.dev's `api.json`, the first provider in
/// [`DATE_SOURCES`] order that lists each.
fn models_dev(text: &str) -> Result<std::collections::HashMap<String, Value>> {
    let all: Map<String, Value> =
        serde_json::from_str(text).context("not models.dev's api.json")?;
    let mut order: Vec<&String> = DATE_SOURCES
        .iter()
        .filter_map(|p| all.get_key_value(*p).map(|(k, _)| k))
        .collect();
    order.extend(all.keys().filter(|k| !DATE_SOURCES.contains(&k.as_str())));
    let mut out = std::collections::HashMap::new();
    for p in order {
        let Some(models) = all[p].get("models").and_then(Value::as_object) else {
            continue;
        };
        for (id, m) in models {
            out.entry(id.clone()).or_insert_with(|| m.clone());
        }
    }
    Ok(out)
}

/// Whether models.dev says a model has capability `cap`; `None` when it
/// does not say (`cache` and `search` it never does).
fn models_dev_has(m: &Value, cap: &str) -> Option<bool> {
    let input = |kind: &str| {
        m.pointer("/modalities/input")
            .and_then(Value::as_array)
            .map(|a| a.iter().any(|x| x.as_str() == Some(kind)))
    };
    let flag = |k: &str| m.get(k).and_then(Value::as_bool);
    match cap {
        "vision" => input("image"),
        "pdf" => input("pdf"),
        "audio" => input("audio"),
        "video" => input("video"),
        "tools" => flag("tool_call"),
        "reasoning" => flag("reasoning"),
        "json" => flag("structured_output"),
        _ => None,
    }
}

/// `entry`'s capabilities and limits from its litellm entry `src`, with
/// models.dev's model `dev` filling what litellm does not list.
fn describe(entry: &mut Map<String, Value>, src: &Value, dev: Option<&Value>) {
    let caps: Vec<Value> = CAPABILITIES
        .iter()
        .filter(|(cap, flag)| {
            let litellm = src.get(*flag).and_then(Value::as_bool);
            let priced = *cap == "cache"
                && (src.get("cache_read_input_token_cost").is_some()
                    || entry.contains_key("cache_read_input_token_cost"));
            priced
                || litellm
                    .or_else(|| dev.and_then(|m| models_dev_has(m, cap)))
                    .unwrap_or(false)
        })
        .map(|(cap, _)| Value::from(*cap))
        .collect();
    if !caps.is_empty() {
        entry.insert("capabilities".into(), caps.into());
    }
    for (key, dev_key) in [
        ("max_input_tokens", "/limit/context"),
        ("max_output_tokens", "/limit/output"),
    ] {
        let n = src
            .get(key)
            .and_then(Value::as_u64)
            .or_else(|| dev?.pointer(dev_key)?.as_u64())
            .filter(|n| *n > 0);
        if let Some(n) = n {
            entry.insert(key.into(), n.into());
        }
    }
}

/// `YYYY-MM-DD`, or `YYYY-MM`.
fn is_date(s: &str) -> bool {
    let b = s.as_bytes();
    (b.len() == 10 || b.len() == 7)
        && b[4] == b'-'
        && b.iter()
            .enumerate()
            .all(|(i, c)| matches!(i, 4 | 7) || c.is_ascii_digit())
        && (b.len() == 7 || b[7] == b'-')
}

/// A date written into a model id: `-20250929`, `-2026-03-05`, `@20251001`.
fn date_in_id(id: &str) -> Option<String> {
    let b = id.as_bytes();
    for i in 0..b.len() {
        if i > 0 && b[i - 1].is_ascii_digit() {
            continue;
        }
        let digits = |from: usize, n: usize| {
            b.get(from..from + n)
                .is_some_and(|w| w.iter().all(u8::is_ascii_digit))
        };
        let (y, m, d, end) = if digits(i, 8) {
            (&id[i..i + 4], &id[i + 4..i + 6], &id[i + 6..i + 8], i + 8)
        } else if digits(i, 4)
            && b.get(i + 4) == Some(&b'-')
            && digits(i + 5, 2)
            && b.get(i + 7) == Some(&b'-')
            && digits(i + 8, 2)
        {
            (&id[i..i + 4], &id[i + 5..i + 7], &id[i + 8..i + 10], i + 10)
        } else {
            continue;
        };
        if b.get(end).is_some_and(u8::is_ascii_digit) {
            continue;
        }
        let (yy, mm, dd): (u32, u32, u32) = (y.parse().ok()?, m.parse().ok()?, d.parse().ok()?);
        if (2020..=2099).contains(&yy) && (1..=12).contains(&mm) && (1..=31).contains(&dd) {
            return Some(format!("{y}-{m}-{d}"));
        }
    }
    None
}

/// The id models.dev would list `name` under: Bedrock's region prefix
/// (`us.`) dropped, so `us.anthropic.claude-…` finds `anthropic.claude-…`.
fn lookup_ids(name: &str) -> Vec<String> {
    let mut ids = vec![name.to_owned()];
    if let Some((region, rest)) = name.split_once('.')
        && matches!(
            region,
            "us" | "eu" | "apac" | "au" | "jp" | "ca" | "in" | "global" | "us-gov"
        )
    {
        ids.push(rest.to_owned());
    }
    ids
}

/// DashScope prices have no region in the source key. Alibaba's model
/// metadata can describe them, but another provider's same-named entry
/// can be a different release.
fn dashscope_metadata<'a>(providers: &'a Map<String, Value>, name: &str) -> Option<&'a Value> {
    ["alibaba", "alibaba-cn"]
        .iter()
        .find_map(|provider| providers.get(*provider)?.get("models")?.get(name))
}

fn report_changes(previous: &Document, next: &Document) {
    eprintln!(
        "Price catalog changes since {} ({})",
        previous.date, previous.version
    );
    let old: std::collections::BTreeMap<_, _> = previous
        .models
        .iter()
        .map(|entry| (entry.price.model.as_str(), entry))
        .collect();
    for entry in &next.models {
        let model = entry.price.model.as_str();
        let Some(before) = old.get(model) else {
            eprintln!("  Added {model}");
            continue;
        };
        if before.info.price_setter != entry.info.price_setter {
            eprintln!(
                "  Provider changed for {model}: {} -> {}",
                before.info.price_setter.as_deref().unwrap_or("unknown"),
                entry.info.price_setter.as_deref().unwrap_or("unknown")
            );
        }
        if before.price != entry.price
            || before.info.batch_rates != entry.info.batch_rates
            || before.info.tool_prices != entry.info.tool_prices
        {
            eprintln!(
                "  Rates changed for {model}: input {} -> {}, output {} -> {} (µUSD per million tokens)",
                before.price.input, entry.price.input, before.price.output, entry.price.output
            );
        }
    }
    for model in old.keys() {
        if next
            .models
            .binary_search_by(|entry| entry.price.model.as_str().cmp(model))
            .is_err()
        {
            eprintln!("  Removed {model}");
        }
    }
}

pub(crate) fn prepare_managed_assets(
    base: &Path,
    out: &Path,
    prices_path: Option<&Path>,
    provider: Option<&str>,
) -> Result<()> {
    let input = prices_path
        .map(|path| {
            std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))
        })
        .transpose()?;
    let rows = managed::rows(input.as_deref(), provider)?;
    let mut publication: Value = serde_json::from_slice(&std::fs::read(base)?)?;
    anyhow::ensure!(
        publication["schema"] == 1 && publication["suppliers"].is_object(),
        "expected a unified website price publication"
    );
    let mut catalog: Document =
        serde_json::from_value(std::mem::take(&mut publication["catalog"]))?;
    catalog.validate().map_err(anyhow::Error::msg)?;
    let date = chrono_today();
    let replacements = Document::from_litellm(&serde_json::to_string(&rows)?, date.clone())
        .map_err(anyhow::Error::msg)?;
    for entry in &replacements.models {
        let previous = catalog
            .models
            .binary_search_by(|old| old.price.model.cmp(&entry.price.model))
            .ok()
            .and_then(|index| catalog.models[index].info.cny_quote.as_ref());
        if let (Some(previous), Some(next)) = (previous, &entry.info.cny_quote) {
            anyhow::ensure!(
                next.rate_date >= previous.rate_date,
                "refusing to roll back the exchange rate for {}",
                entry.price.model
            );
        }
    }
    let before = Document {
        schema: catalog.schema,
        version: catalog.version.clone(),
        date: catalog.date.clone(),
        models: catalog.models.clone(),
    };
    catalog.schema = catalog.schema.max(replacements.schema);
    let updated = catalog
        .with_replacements(replacements.models, date)
        .map_err(anyhow::Error::msg)?;
    report_changes(&before, &updated);
    publication["catalog"] = serde_json::to_value(updated)?;
    add_regional_quotes(&mut publication)?;
    write_assets(out, &publication)
}

pub(crate) fn prepare_assets(
    litellm: &Path,
    models_dev: &Path,
    source_quotes: &Path,
    out: &Path,
    metadata: &[std::ffi::OsString],
) -> Result<()> {
    let snapshot: Value = serde_json::from_slice(&std::fs::read(source_quotes)?)?;
    let provider_models: Value = serde_json::from_slice(&std::fs::read(models_dev)?)?;
    let model_index: Value = serde_json::from_slice(&std::fs::read(litellm)?)?;
    let supplier_models = metadata
        .iter()
        .map(|path| -> Result<Value> { Ok(serde_json::from_slice(&std::fs::read(path)?)?) })
        .collect::<Result<Vec<_>>>()?;
    let suppliers = suppliers::normalize(
        &snapshot,
        [
            supplier_models.first().unwrap_or(&Value::Null),
            supplier_models.get(1).unwrap_or(&Value::Null),
        ],
        &provider_models,
        &model_index,
    )?;
    let catalog = build_catalog(litellm, None, Some(models_dev), None, Some(&snapshot))?;
    let mut publication =
        serde_json::json!({"schema": 1, "catalog": catalog, "suppliers": suppliers});
    add_regional_quotes(&mut publication)?;
    write_assets(out, &publication)
}

pub(crate) fn prepare_dashscope_assets(base: &Path, out: &Path) -> Result<()> {
    let mut publication: Value = serde_json::from_slice(&std::fs::read(base)?)?;
    anyhow::ensure!(
        publication["schema"] == 1,
        "expected a unified website price publication"
    );
    let catalog: Document = serde_json::from_value(publication["catalog"].clone())?;
    catalog.validate().map_err(anyhow::Error::msg)?;
    add_dashscope_quotes(&mut publication)?;
    write_assets(out, &publication)
}

fn add_regional_quotes(publication: &mut Value) -> Result<()> {
    let quotes: Map<String, Value> =
        serde_json::from_str(include_str!("../data/official-regional-quotes.json"))?;
    publication["suppliers"]
        .as_object_mut()
        .context("expected supplier directory")?
        .extend(quotes);
    add_dashscope_quotes(publication)
}

fn add_dashscope_quotes(publication: &mut Value) -> Result<()> {
    let supplier: Value =
        serde_json::from_str(include_str!("../data/dashscope-beijing-quotes.json"))?;
    let entries = supplier["quotes"]
        .as_array()
        .context("expected DashScope quotes")?;
    let mut models = std::collections::BTreeSet::new();
    for entry in entries {
        let model = entry["model"]
            .as_str()
            .context("expected DashScope model ID")?;
        anyhow::ensure!(
            !model.is_empty() && models.insert(model),
            "invalid or duplicate DashScope model ID: {model}"
        );
        let rates = entry["rates"]
            .as_array()
            .filter(|rates| !rates.is_empty())
            .with_context(|| format!("missing DashScope rates for {model}"))?;
        for rate in rates {
            anyhow::ensure!(
                rate["conditions"]["region"] == "dashscope.aliyuncs.com"
                    && (rate["text"].as_str().is_some()
                        || (rate["currency"] == "CNY"
                            && rate["unit"].as_str().is_some()
                            && rate["amount"]
                                .as_str()
                                .and_then(|amount| amount.parse::<f64>().ok())
                                .is_some_and(|amount| amount.is_finite() && amount >= 0.0))),
                "invalid Beijing DashScope rate for {model}"
            );
        }
    }
    publication["suppliers"]
        .as_object_mut()
        .context("expected supplier directory")?
        .insert("dashscope_cn".into(), supplier);
    Ok(())
}

fn write_assets(out: &Path, publication: &Value) -> Result<()> {
    std::fs::create_dir_all(out)?;
    let manifest = out.join("price-assets.json");
    if manifest.is_file() {
        std::fs::remove_file(&manifest)?;
    }
    let bytes = serde_json::to_vec(publication)?;
    std::fs::write(out.join("price-catalog.json"), &bytes)?;
    std::fs::write(
        manifest,
        serde_json::to_vec(&serde_json::json!({
            "schema": 1, "files": {"price-catalog.json": hex::encode(Sha256::digest(&bytes))}
        }))?,
    )?;
    Ok(())
}

pub(crate) fn run(
    file: &Path,
    date: Option<&str>,
    models_dev_file: Option<&Path>,
    publish: &Path,
    previous: Option<&Path>,
    legacy: Option<&Path>,
    source_quotes: Option<&Path>,
) -> Result<()> {
    let source_quotes = source_quotes
        .map(|path| -> Result<Value> {
            let bytes =
                std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
            Ok(serde_json::from_slice(&bytes)?)
        })
        .transpose()?;
    let catalog = build_catalog(
        file,
        date,
        models_dev_file,
        previous,
        source_quotes.as_ref(),
    )?;
    std::fs::write(publish, serde_json::to_vec(&catalog)?)?;
    if let Some(path) = legacy {
        let legacy = catalog.legacy_v2().map_err(anyhow::Error::msg)?;
        std::fs::write(path, serde_json::to_vec(&legacy)?)?;
    }
    eprintln!(
        "wrote {} models to {} ({})",
        catalog.models.len(),
        publish.display(),
        catalog.version
    );
    Ok(())
}

fn build_catalog(
    file: &Path,
    date: Option<&str>,
    models_dev_file: Option<&Path>,
    previous: Option<&Path>,
    source_quotes: Option<&Value>,
) -> Result<Document> {
    let dev_text = match models_dev_file {
        Some(p) => {
            Some(std::fs::read_to_string(p).with_context(|| format!("reading {}", p.display()))?)
        }
        None => None,
    };
    let (dates, dev) = match &dev_text {
        Some(t) => (release_dates(t)?, models_dev(t)?),
        None => Default::default(),
    };
    let dev_providers: Map<String, Value> = if let Some(text) = &dev_text {
        serde_json::from_str(text).context("not models.dev's api.json")?
    } else {
        Map::new()
    };
    let text =
        std::fs::read_to_string(file).with_context(|| format!("reading {}", file.display()))?;
    let all: Map<String, Value> =
        serde_json::from_str(&text).context("not litellm's price JSON")?;
    // LiteLLM lists Search today. The official USD price for either
    // standalone endpoint is $0.75 per 1,000 successful requests.
    // https://api-docs.deepseek.com/quick_start/pricing/#search--fetch-api-pricing
    let tool_rate = |id: &str| {
        all.get(id)
            .and_then(|entry| entry.get("input_cost_per_query"))
            .and_then(Value::as_f64)
            .filter(|rate| rate.is_finite() && *rate >= 0.0)
            .map_or(750_000, |rate| {
                #[allow(clippy::cast_possible_truncation)]
                let micro_usd_per_thousand = (rate * 1e9).round() as i64;
                micro_usd_per_thousand
            })
    };
    let mut out: std::collections::BTreeMap<String, Value> = std::collections::BTreeMap::new();
    // The entry trimmed, with who sets its price; `None` for a provider
    // the catalog leaves out.
    let trim = |source_id: &str, name: &str, v: &Value| -> Option<Value> {
        let setter = price_setter(v.get("litellm_provider")?.as_str()?)?;
        if let Some(notice) = retirement_notice(setter, name) {
            eprintln!("Excluded retired quote {source_id} ({notice})");
            return None;
        }
        let mut m: Map<String, Value> = v
            .as_object()?
            .iter()
            .filter(|(k, _)| kept(k))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        if !sources::has_base(&m)
            && let Some(tiers) = v.get("tiered_pricing")
        {
            m.extend(flatten_token_tiers(tiers.as_array()?)?);
        }
        if !sources::has_base(&m) {
            return None;
        }
        m.insert("price_setter".into(), setter.into());
        if moonshot_responses_model(setter, name) {
            // Official Responses Web Search, USD per successful call.
            // https://platform.kimi.ai/docs/api/responses
            m.insert(
                "search_context_cost_per_query".into(),
                serde_json::json!({"search_context_size_medium": 0.005}),
            );
            m.insert("web_search_billing_unit".into(), "per_query".into());
        }
        let evidence = sources::compare(&mut m, source_id, name, &dev_providers);
        m.insert(
            "price_evidence".into(),
            serde_json::to_value(evidence).ok()?,
        );
        let batch = fastllm_core::catalog::batch_rates(v);
        if !batch.is_empty() {
            m.insert("batch_rates".into(), serde_json::to_value(batch).ok()?);
        }
        if setter == "deepseek" && name == "deepseek-flash" {
            m.insert(
                "tool_prices".into(),
                serde_json::json!({
                    "search": tool_rate("deepseek/search"),
                    "fetch": tool_rate("deepseek/fetch"),
                }),
            );
        }
        let d = if setter == "dashscope" {
            dashscope_metadata(&dev_providers, name)
        } else {
            lookup_ids(name).iter().find_map(|id| dev.get(id))
        };
        describe(&mut m, v, d);
        Some(Value::Object(m))
    };
    // Vendors' own APIs first: Gemini's own price beats Vertex's listing
    // of the same model under its bare name.
    for (name, v) in &all {
        let Some((prefix, rest)) = name.split_once('/') else {
            continue;
        };
        if DIRECT.contains(&prefix)
            && !rest.contains('/')
            && supports_billing(rest, v)
            && let Some(t) = trim(name, rest, v)
        {
            select_gateway_quote(&mut out, rest, t);
        }
    }
    for (name, v) in &all {
        if name != "sample_spec"
            && !name.contains('/')
            && supports_billing(name, v)
            && let Some(t) = trim(name, name, v)
        {
            select_gateway_quote(&mut out, name, t);
        }
    }
    if let Some(official) = source_quotes {
        for (model, mut row) in sources::gemini_image_rows(official)? {
            let metadata = lookup_ids(&model).iter().find_map(|id| dev.get(id));
            let key = format!("gemini/{model}");
            let raw = all.get(&key).or_else(|| all.get(&model));
            if let Some(current) = out.get(&model) {
                if current.get("litellm_provider").and_then(Value::as_str) != Some("gemini") {
                    eprintln!("Gemini official quote for {model} has a different catalog provider");
                }
                continue;
            }
            describe(&mut row, raw.unwrap_or(&Value::Null), metadata);
            eprintln!("Added {model} from the official Gemini token price table");
            out.insert(model, Value::Object(row));
        }
    }
    for (name, v) in &mut out {
        let release = if v.get("price_setter").and_then(Value::as_str) == Some("dashscope") {
            dashscope_metadata(&dev_providers, name)
                .and_then(|model| model.get("release_date"))
                .and_then(Value::as_str)
                .filter(|date| is_date(date))
                .map(str::to_owned)
        } else {
            lookup_ids(name)
                .iter()
                .find_map(|id| dates.get(id).cloned())
        };
        let d = release.or_else(|| date_in_id(name));
        if let (Some(d), Some(m)) = (d, v.as_object_mut()) {
            m.insert("release_date".into(), d.into());
        }
    }
    if out.len() < 100 {
        bail!(
            "only {} supported models found; is this litellm's price file?",
            out.len()
        );
    }
    let date = match date {
        Some(d) => d.to_owned(),
        None => chrono_today(),
    };
    // Reviewed rows replace the entire rate card and its metadata.
    out.extend(managed::rows(None, None)?);
    let json = serde_json::to_string(&out)?;
    let catalog = Document::from_litellm(&json, date).map_err(anyhow::Error::msg)?;
    let mut single_source = 0;
    let mut conflicts = 0;
    for entry in &catalog.models {
        let check = entry
            .info
            .price_evidence
            .as_ref()
            .and_then(|e| e.models_dev.as_ref());
        match check {
            None => single_source += 1,
            Some(check) if check.result == ComparisonResult::Conflict => {
                conflicts += 1;
                eprintln!(
                    "Source disagreement for {} ({}/{}): {}",
                    entry.price.model,
                    check.provider,
                    check.model,
                    check.differences.join(", ")
                );
            }
            Some(_) => {}
        }
    }
    eprintln!(
        "Price source review: {single_source} with no comparable second quote, {conflicts} with differing rates"
    );
    if let Some(path) = previous {
        let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
        let before: Document = serde_json::from_slice(&bytes)
            .with_context(|| format!("reading previous price catalog {}", path.display()))?;
        before.validate().map_err(anyhow::Error::msg)?;
        report_changes(&before, &catalog);
    }
    Ok(catalog)
}

/// Today in UTC as YYYY-MM-DD, from the system clock, without a date crate.
fn chrono_today() -> String {
    let days = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() / 86_400);
    // Civil from days (Howard Hinnant's algorithm).
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gateway_prices_prefer_first_party_over_dashscope_for_the_same_model() {
        for (model, maker) in [
            ("kimi-k2.7-code", "moonshot"),
            ("kimi-k3.1-pro", "moonshot"),
            ("deepseek-v4-pro", "deepseek"),
        ] {
            let cloud =
                serde_json::json!({"price_setter": "dashscope", "input_cost_per_token": 2e-6});
            let direct = serde_json::json!({"price_setter": maker, "input_cost_per_token": 1e-6});
            for (first, second) in [(&cloud, &direct), (&direct, &cloud)] {
                let mut rows = std::collections::BTreeMap::new();
                select_gateway_quote(&mut rows, model, first.clone());
                assert_eq!(&rows[model], first);
                select_gateway_quote(&mut rows, model, second.clone());
                assert_eq!(rows[model], direct);
            }
        }
    }

    #[test]
    fn beijing_dashscope_keeps_semantic_rate_conditions_and_metadata() {
        let mut publication = serde_json::json!({"suppliers": {}});
        add_dashscope_quotes(&mut publication).unwrap();
        let entries = publication["suppliers"]["dashscope_cn"]["quotes"]
            .as_array()
            .unwrap();
        let entry = |model: &str| entries.iter().find(|row| row["model"] == model).unwrap();
        for (model, released, context) in [
            ("kimi-k3", "2026-07-16", 1_048_576),
            ("antdigital/Ling-3.1-flash", "2026-10-29", 1_048_576),
            ("cmaas-glm-5.3", "2026-08-18", 1_048_576),
            ("cmaas-qwen3.8-flash", "2026-08-26", 1_000_000),
            ("deepseek-r1-distill-llama-70b", "2025-01-20", 128_000),
            ("deepseek-r1-distill-qwen-1.5b", "2025-01-20", 32_768),
            ("deepseek-v4-flash-0731", "2026-07-31", 1_000_000),
        ] {
            let quote = entry(model);
            assert_eq!(quote["release_date"], released, "{model}");
            assert_eq!(quote["context_tokens"], context, "{model}");
        }
        let has_rate = |row: &Value, kind: &str, amount: &str, field: &str, condition: &str| {
            row["rates"].as_array().unwrap().iter().any(|rate| {
                rate["kind"] == kind
                    && rate["amount"] == amount
                    && rate["conditions"][field] == condition
            })
        };

        let plus = entry("qwen-plus");
        assert!(has_rate(plus, "output", "2", "mode", "Non-thinking"));
        assert!(has_rate(plus, "output", "8", "mode", "Thinking"));

        for (model, amount, unit) in [
            ("qwen-plus-2024-12-20", "0.8", "MTok"),
            ("qwen-plus-2025-01-12", "0.8", "MTok"),
            ("qwen-vl-ocr-2024-10-28", "5", "MTok"),
            ("qwen-image-2.1-turbo", "0.1", "image"),
            ("qwen-audio-3.0-asr-flash-streaming", "0.00033", "seconds"),
            ("qwen-audio-3.1-tts-plus", "1.4", "10,000 chars"),
        ] {
            assert!(
                entry(model)["rates"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|rate| rate["amount"] == amount && rate["unit"] == unit),
                "{model}"
            );
        }
        assert_eq!(
            entry("qwen-audio-turbo")["rates"][0]["text"],
            "Free trial only"
        );
        assert!(entries.iter().all(|row| {
            row["model"]
                .as_str()
                .is_some_and(|name| !name.starts_with("qwen1.5-"))
        }));

        let omni = entry("qwen3.5-omni-flash");
        assert!(has_rate(omni, "audioInput", "18", "modality", "Audio"));
        assert!(has_rate(
            omni,
            "output",
            "13.3",
            "modality",
            "Text from multimodal input"
        ));
        assert!(has_rate(
            omni,
            "audioOutput",
            "72",
            "modality",
            "Audio output only billed"
        ));

        let qwen4 = entry("qwen4-max");
        assert_eq!(qwen4["context_tokens"], 1_000_000);
        assert!(has_rate(
            qwen4,
            "batch",
            "5",
            "modality",
            "Batch File input"
        ));
        let direct = entry("vanchin/deepseek-v4.1-flash");
        assert!(
            !direct["capabilities"]
                .as_array()
                .unwrap()
                .iter()
                .any(|cap| cap == "search")
        );
    }

    #[test]
    fn dashscope_checks_retirement_and_metadata_by_exact_provider_and_model() {
        assert!(retirement_notice("dashscope", "deepseek-v4-flash").is_some());
        assert!(retirement_notice("dashscope", "deepseek-v4-flash-us").is_some());
        assert!(retirement_notice("dashscope", "deepseek-v4-flash-0731").is_none());
        assert!(retirement_notice("deepseek", "deepseek-v4-flash").is_none());

        let providers = serde_json::from_str(
            r#"{
                "deepseek": {"models": {"deepseek-v4-flash": {"release_date": "2026-12-14"}}},
                "alibaba-cn": {"models": {
                    "deepseek-v4-flash-0731": {"release_date": "2026-07-31"}
                }}
            }"#,
        )
        .unwrap();
        assert!(dashscope_metadata(&providers, "deepseek-v4-flash").is_none());
        assert_eq!(
            dashscope_metadata(&providers, "deepseek-v4-flash-0731").unwrap()["release_date"],
            "2026-07-31"
        );
    }

    #[test]
    fn catalog_checks_the_model_and_meter_for_non_chat_prices() {
        let embedding = serde_json::json!({
            "litellm_provider": "gemini", "mode": "embedding",
            "input_cost_per_token": 1.5e-7, "output_cost_per_token": 0.0
        });
        assert!(supports_billing("gemini-embedding-001", &embedding));
        assert!(!supports_billing("gemini-embedding-2", &embedding));

        let speech = serde_json::json!({
            "litellm_provider": "gemini", "mode": "audio_speech",
            "input_cost_per_token": 5e-7, "output_cost_per_token": 9e-6,
            "output_cost_per_audio_token": 9e-6
        });
        assert!(supports_billing("gemini-3.8-flash-tts", &speech));
        assert!(!supports_billing(
            "gemini-3.8-flash-tts",
            &serde_json::json!({"litellm_provider": "gemini", "mode": "audio_speech"})
        ));

        let transcription = serde_json::json!({
            "litellm_provider": "gemini", "mode": "audio_transcription",
            "input_cost_per_token": 2e-6, "output_cost_per_token": 12e-6,
            "input_cost_per_audio_token": 2e-6
        });
        assert!(supports_billing("gemini-3.5-transcribe", &transcription));
        assert!(!supports_billing(
            "gemini-3.5-transcribe-live",
            &transcription
        ));
        for mode in ["realtime", "image_generation"] {
            assert!(!supports_billing(
                "gemini-3.1-flash-image",
                &serde_json::json!({"litellm_provider": "gemini", "mode": mode})
            ));
        }

        let rows = serde_json::json!({
            "gemini-embedding-001": embedding,
            "gemini-3.8-flash-tts": speech,
            "gemini-3.5-transcribe": transcription
        });
        let snapshot =
            fastllm_core::catalog::Document::from_litellm(&rows.to_string(), "2026-12-22".into())
                .unwrap();
        assert_eq!(snapshot.models.len(), 3);
        assert_eq!(snapshot.models[0].price.extras.input_audio, Some(2_000_000));
        assert_eq!(
            snapshot.models[1].price.extras.output_audio,
            Some(9_000_000)
        );
        assert_eq!(snapshot.models[2].price.input, 150_000);
        assert_eq!(snapshot.models[2].price.output, 0);
    }

    #[test]
    fn token_ranges_keep_base_and_long_context_rates() {
        let input = serde_json::json!([
            {"range": [0, 256000.0], "input_cost_per_token": 4e-7,
             "output_cost_per_token": 1.2e-6, "cache_read_input_token_cost": 8e-8},
            {"range": [256000.0, 1_000_000], "input_cost_per_token": 1.2e-6,
             "output_cost_per_token": 3.6e-6, "cache_read_input_token_cost": 2.4e-7}
        ]);
        let rates = flatten_token_tiers(input.as_array().unwrap()).unwrap();
        assert_eq!(rates["input_cost_per_token"], 4e-7);
        assert_eq!(rates["output_cost_per_token_above_256k_tokens"], 3.6e-6);
        assert_eq!(
            rates["cache_read_input_token_cost_above_256k_tokens"],
            2.4e-7
        );
        let mut gap = input;
        gap[1]["range"][0] = serde_json::json!(257000);
        assert!(flatten_token_tiers(gap.as_array().unwrap()).is_none());
    }

    #[test]
    fn dates_in_ids() {
        assert_eq!(
            date_in_id("claude-sonnet-4-5-20250929").as_deref(),
            Some("2025-09-29")
        );
        assert_eq!(
            date_in_id("gpt-5.4-2026-03-05").as_deref(),
            Some("2026-03-05")
        );
        assert_eq!(
            date_in_id("anthropic.claude-haiku-4-5@20251001").as_deref(),
            Some("2025-10-01")
        );
        assert_eq!(
            date_in_id("us.anthropic.claude-3-5-sonnet-20240620-v1:0").as_deref(),
            Some("2024-06-20")
        );
        assert_eq!(date_in_id("gpt-4o"), None);
        assert_eq!(date_in_id("model-123456789"), None);
        assert_eq!(date_in_id("doubao-seed-2-1-pro-260628"), None);
    }

    #[test]
    fn capabilities_from_litellm_then_models_dev() {
        let litellm = serde_json::json!({
            "supports_vision": true,
            "supports_function_calling": true,
            "supports_reasoning": false,
            "cache_read_input_token_cost": 1e-7,
            "max_input_tokens": 128_000
        });
        let dev = serde_json::json!({
            "reasoning": true,
            "structured_output": true,
            "modalities": {"input": ["text", "image", "pdf"]},
            "limit": {"context": 200_000, "output": 16_384}
        });
        let mut m = Map::new();
        describe(&mut m, &litellm, Some(&dev));
        assert_eq!(
            m["capabilities"],
            serde_json::json!(["vision", "tools", "json", "cache", "pdf"]),
            "litellm's no to reasoning wins; models.dev fills json and pdf; \
             a cache price means caching"
        );
        assert_eq!(m["max_input_tokens"], 128_000, "litellm's limit wins");
        assert_eq!(m["max_output_tokens"], 16_384, "models.dev's fills the gap");

        let mut none = Map::new();
        describe(&mut none, &serde_json::json!({}), None);
        assert!(none.is_empty());
    }

    #[test]
    fn bedrock_regions_are_dropped_for_lookup() {
        assert_eq!(
            lookup_ids("us.anthropic.claude-x"),
            ["us.anthropic.claude-x", "anthropic.claude-x"]
        );
        assert_eq!(lookup_ids("gpt-5.4"), ["gpt-5.4"]);
    }
}
