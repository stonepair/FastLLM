//! `cargo xtask update-prices <litellm json> [date]`: rewrites the built-in
//! price catalog, `crates/core/data/prices.json`, from litellm's
//! `model_prices_and_context_window.json`.
//!
//! Kept: chat and responses models with an input and output price, and of
//! each only the fields the catalog reads, plus `price_setter`: whose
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
use serde_json::{Map, Value};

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

/// Fields the catalog reads; everything else is dropped.
fn kept(field: &str) -> bool {
    field.contains("cost")
        || matches!(
            field,
            "mode" | "litellm_provider" | "provider_specific_entry" | "web_search_billing_unit"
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

fn is_chat(v: &Value) -> bool {
    matches!(
        v.get("mode").and_then(Value::as_str),
        Some("chat" | "responses")
    ) && v.get("input_cost_per_token").is_some()
        && v.get("output_cost_per_token").is_some()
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
            let priced = *cap == "cache" && src.get("cache_read_input_token_cost").is_some();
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

pub(crate) fn run(
    root: &Path,
    file: &Path,
    date: Option<&str>,
    models_dev_file: Option<&Path>,
) -> Result<()> {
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
    let text =
        std::fs::read_to_string(file).with_context(|| format!("reading {}", file.display()))?;
    let all: Map<String, Value> =
        serde_json::from_str(&text).context("not litellm's price JSON")?;
    let mut out: std::collections::BTreeMap<String, Value> = std::collections::BTreeMap::new();
    // The entry trimmed, with who sets its price; `None` for a provider
    // the catalog leaves out.
    let trim = |name: &str, v: &Value| -> Option<Value> {
        let setter = price_setter(v.get("litellm_provider")?.as_str()?)?;
        let mut m: Map<String, Value> = v
            .as_object()?
            .iter()
            .filter(|(k, _)| kept(k))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        m.insert("price_setter".into(), setter.into());
        let d = lookup_ids(name).iter().find_map(|id| dev.get(id));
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
            && is_chat(v)
            && let Some(t) = trim(rest, v)
        {
            out.entry(rest.to_owned()).or_insert(t);
        }
    }
    for (name, v) in &all {
        if name != "sample_spec"
            && !name.contains('/')
            && is_chat(v)
            && let Some(t) = trim(name, v)
        {
            out.entry(name.clone()).or_insert(t);
        }
    }
    let mut dated = 0;
    for (name, v) in &mut out {
        let d = lookup_ids(name)
            .iter()
            .find_map(|id| dates.get(id).cloned())
            .or_else(|| date_in_id(name));
        if let (Some(d), Some(m)) = (d, v.as_object_mut()) {
            m.insert("release_date".into(), d.into());
            dated += 1;
        }
    }
    let described = out
        .values()
        .filter(|v| v.get("capabilities").is_some())
        .count();
    if out.len() < 100 {
        bail!(
            "only {} chat models found; is this litellm's price file?",
            out.len()
        );
    }
    let data = root.join("crates/core/data");
    let mut json = serde_json::to_string_pretty(&out)?;
    json.push('\n');
    std::fs::write(data.join("prices.json"), json)?;
    let date = match date {
        Some(d) => d.to_owned(),
        None => chrono_today(),
    };
    std::fs::write(data.join("prices.date"), format!("{date}\n"))?;
    eprintln!(
        "wrote {} models to crates/core/data/prices.json ({date}), {dated} with a release date, \
         {described} with capabilities",
        out.len()
    );
    Ok(())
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
