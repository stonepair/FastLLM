//! Refreshes supplier prices from public catalogs. Only the offline xtask calls these sources.

mod vertex;

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use reqwest::{Url, blocking::Client};
use serde_json::{Value, json};

use super::suppliers;

const OPENROUTER: &str = "https://openrouter.ai/api/v1/models";
const VERCEL: &str = "https://ai-gateway.vercel.sh/v1/models";
const AZURE: &str = "https://prices.azure.com/api/retail/prices";
const AWS: &str = "https://pricing.us-east-1.amazonaws.com/offers/v1.0/aws";
const MAX_RESPONSE: u64 = 16 * 1024 * 1024;

#[derive(Clone, Copy)]
enum Supplier {
    Azure,
    Bedrock,
    OpenRouter,
    Vercel,
    Vertex,
}

impl Supplier {
    const ALL: [Self; 5] = [
        Self::Azure,
        Self::Bedrock,
        Self::OpenRouter,
        Self::Vercel,
        Self::Vertex,
    ];

    fn id(self) -> &'static str {
        match self {
            Self::Azure => "azure",
            Self::Bedrock => "bedrock",
            Self::OpenRouter => "openrouter",
            Self::Vercel => "vercel",
            Self::Vertex => "vertex",
        }
    }

    fn collect(self, client: &Client) -> Result<Value> {
        let (url, quotes) = match self {
            Self::Azure => (AZURE, azure(client)?),
            Self::Bedrock => (AWS, bedrock(client)?),
            Self::OpenRouter => (OPENROUTER, gateway(client, OPENROUTER)?),
            Self::Vercel => (VERCEL, gateway(client, VERCEL)?),
            Self::Vertex => (vertex::PUBLIC, vertex::collect(client)?),
        };
        ensure!(
            !quotes.is_empty(),
            "{} returned no usable prices",
            self.id()
        );
        Ok(json!({"url": url, "status": "current", "quotes": quotes}))
    }
}

pub(crate) fn run(path: &Path, names: &[OsString]) -> Result<()> {
    let mut selected = BTreeMap::new();
    if names.is_empty() {
        for supplier in Supplier::ALL {
            selected.insert(supplier.id(), supplier);
        }
    }
    for name in names {
        let supplier = Supplier::ALL
            .into_iter()
            .find(|supplier| name == OsStr::new(supplier.id()))
            .with_context(|| {
                format!(
                    "unknown price supplier {}; use azure, bedrock, openrouter, vercel or vertex",
                    name.to_string_lossy()
                )
            })?;
        selected.insert(supplier.id(), supplier);
    }

    let client = Client::builder()
        .user_agent("FastLLM-xtask-price-collector/1")
        .timeout(Duration::from_secs(25))
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    let fresh = std::thread::scope(|scope| -> Result<Vec<_>> {
        let downloads = selected
            .into_iter()
            .map(|(id, supplier)| {
                let client = &client;
                (id, scope.spawn(move || supplier.collect(client)))
            })
            .collect::<Vec<_>>();
        downloads
            .into_iter()
            .map(|(id, task)| {
                let value = task
                    .join()
                    .map_err(|_| anyhow::anyhow!("{id} collector stopped unexpectedly"))?
                    .with_context(|| format!("collecting {id} prices"))?;
                Ok((id, value))
            })
            .collect()
    })?;
    merge_and_save(path, &fresh)?;
    for (id, source) in fresh {
        let count = source["quotes"].as_array().map_or(0, Vec::len);
        eprintln!("{id}: {count} quotes");
    }
    eprintln!("Updated {}", path.display());
    Ok(())
}

fn response(client: &Client, url: Url) -> Result<Vec<u8>> {
    let host = url.host_str().unwrap_or_default().to_owned();
    let response = client
        .get(url)
        .send()?
        .error_for_status()
        .with_context(|| format!("HTTP request to {host}"))?;
    ensure!(
        response.status().is_success(),
        "unexpected HTTP {} from {host}",
        response.status(),
    );
    let mut bytes = Vec::new();
    response.take(MAX_RESPONSE + 1).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 <= MAX_RESPONSE,
        "supplier response exceeds 16 MiB"
    );
    Ok(bytes)
}

fn request_json(client: &Client, url: Url) -> Result<Value> {
    let bytes = response(client, url)?;
    Ok(serde_json::from_slice(&bytes)?)
}

/// Validate pagination links before making another request.
fn next_page(next: &Value, base: &Url) -> Result<Option<Url>> {
    let Some(next) = next.as_str().filter(|next| !next.is_empty()) else {
        ensure!(
            next.is_null() || next == "",
            "invalid supplier pagination link"
        );
        return Ok(None);
    };
    let url = base.join(next).context("invalid supplier pagination URL")?;
    ensure!(
        url.origin() == base.origin()
            && url.path() == base.path()
            && url.username().is_empty()
            && url.password().is_none(),
        "supplier pagination URL is outside the price endpoint"
    );
    Ok(Some(url))
}

fn gateway(client: &Client, endpoint: &str) -> Result<Vec<Value>> {
    let base = Url::parse(endpoint)?;
    let mut next = Some(base.clone());
    let mut seen = BTreeSet::new();
    let mut models = BTreeMap::new();
    let mut expected = None;
    let mut listed = 0;
    while let Some(url) = next {
        ensure!(
            seen.len() < 50 && seen.insert(url.clone()),
            "invalid model catalog pagination"
        );
        let page = request_json(client, url)?;
        expected = expected.or_else(|| page["total_count"].as_u64());
        let data = page["data"]
            .as_array()
            .context("supplier response is missing models")?;
        listed += data.len() as u64;
        for model in data {
            if let Some((id, row)) = gateway_quote(model)? {
                models.insert(id, row);
            }
        }
        next = next_page(&page["links"]["next"], &base)?;
    }
    if let Some(expected) = expected {
        ensure!(
            listed >= expected,
            "incomplete model catalog: fetched {listed} of {expected}"
        );
    }
    Ok(models.into_values().collect())
}

fn gateway_quote(model: &Value) -> Result<Option<(String, Value)>> {
    let id = model["id"]
        .as_str()
        .filter(|id| !id.is_empty())
        .context("model is missing its ID")?;
    let Some(pricing) = model["pricing"].as_object() else {
        ensure!(model["pricing"].is_null(), "invalid pricing for {id}");
        return Ok(None);
    };
    if pricing.is_empty()
        || pricing.values().all(|rate| {
            rate.as_f64()
                .or_else(|| rate.as_str()?.parse::<f64>().ok())
                .is_some_and(|rate| rate < 0.0)
        })
    {
        return Ok(None);
    }
    let metadata: serde_json::Map<_, _> =
        ["architecture", "modalities", "supported_parameters", "tags"]
            .into_iter()
            .filter_map(|key| model.get(key).map(|value| (key.to_owned(), value.clone())))
            .collect();
    Ok(Some((
        id.to_owned(),
        json!({
            "model": id,
            "pricing": pricing,
            "type": model["type"],
            "top_provider": model["top_provider"],
            "model_metadata": metadata,
        }),
    )))
}

fn azure(client: &Client) -> Result<Vec<Value>> {
    let base = Url::parse(AZURE)?;
    let mut first = base.clone();
    first.query_pairs_mut()
        .append_pair("$filter", "serviceName eq 'Foundry Models' and armRegionName eq 'eastus' and priceType eq 'Consumption'")
        .append_pair("currencyCode", "'USD'");
    let mut next = Some(first);
    let mut seen = BTreeSet::new();
    let mut meters = BTreeMap::new();
    let now = fastllm_core::clock::unix_secs();
    while let Some(url) = next {
        ensure!(
            seen.len() < 50 && seen.insert(url.clone()),
            "invalid Azure price pagination"
        );
        let page = request_json(client, url)?;
        let items = page["Items"]
            .as_array()
            .context("Azure retail feed has no Items array")?;
        for item in items {
            if !item["productName"]
                .as_str()
                .is_some_and(|name| name.starts_with("Azure OpenAI"))
            {
                continue;
            }
            ensure!(
                item["currencyCode"] == "USD" && item["armRegionName"] == "eastus",
                "unexpected Azure currency or region"
            );
            let begin = item["effectiveStartDate"]
                .as_str()
                .context("Azure meter is missing its effective date")?;
            let effective = chrono::DateTime::parse_from_rfc3339(begin)?.timestamp();
            if effective > now
                || item["effectiveEndDate"]
                    .as_str()
                    .filter(|end| !end.is_empty())
                    .map(chrono::DateTime::parse_from_rfc3339)
                    .transpose()?
                    .is_some_and(|end| end.timestamp() <= now)
            {
                continue;
            }
            let meter = item["meterId"]
                .as_str()
                .context("Azure price has no meter ID")?;
            let price = item["retailPrice"]
                .as_f64()
                .context("Azure retail price is missing")?;
            ensure!(
                price.is_finite() && price >= 0.0,
                "invalid Azure price for {meter}"
            );
            let tier = item["tierMinimumUnits"].as_f64().unwrap_or_default();
            ensure!(tier.is_finite() && tier >= 0.0, "invalid Azure meter tier");
            let key = (meter.to_owned(), tier.to_string());
            let row = json!({
                "source_product": item["productName"],
                "sku": item["skuId"],
                "sku_label": item["skuName"],
                "meter": meter,
                "name": item["meterName"],
                "region": item["armRegionName"],
                "price": item["retailPrice"],
                "unit": item["unitOfMeasure"],
                "tier_minimum_units": tier,
            });
            if meters
                .get(&key)
                .is_none_or(|(current, _)| effective > *current)
            {
                meters.insert(key, (effective, row));
            }
        }
        next = next_page(&page["NextPageLink"], &base)?;
    }
    Ok(meters.into_values().map(|(_, row)| row).collect())
}

fn bedrock(client: &Client) -> Result<Vec<Value>> {
    let mut meters = BTreeMap::new();
    for service in ["AmazonBedrock", "AmazonBedrockFoundationModels"] {
        let url = Url::parse(&format!("{AWS}/{service}/current/us-east-1/index.json"))?;
        let prices = request_json(client, url)?;
        ensure!(prices["offerCode"] == service, "unexpected AWS price list");
        let products = prices["products"]
            .as_object()
            .context("AWS price list has no products")?;
        let terms = prices["terms"]["OnDemand"]
            .as_object()
            .context("AWS price list has no on-demand rates")?;
        let before = meters.len();
        for (sku, product) in products {
            let attributes = &product["attributes"];
            let Some(model) = attributes["model"]
                .as_str()
                .filter(|model| !model.is_empty())
            else {
                continue;
            };
            let Some(product_terms) = terms.get(sku).and_then(Value::as_object) else {
                continue;
            };
            for term in product_terms.values() {
                for (code, price) in term["priceDimensions"].as_object().into_iter().flatten() {
                    let amount = price["pricePerUnit"]["USD"]
                        .as_str()
                        .context("AWS rate is missing its USD price")?;
                    let number: f64 = amount.parse().context("invalid AWS price")?;
                    ensure!(
                        number.is_finite() && number >= 0.0,
                        "invalid AWS rate {code}"
                    );
                    meters.insert(
                        code.clone(),
                        json!({
                            "model_label": model,
                            "sku": sku,
                            "meter": code,
                            "usage": attributes["usagetype"],
                            "tier": attributes["service_tier"],
                            "region": attributes["regionCode"],
                            "begin": price["beginRange"],
                            "end": price["endRange"],
                            "unit": price["unit"],
                            "price": amount,
                        }),
                    );
                }
            }
        }
        ensure!(meters.len() > before, "{service} had no model prices");
    }
    Ok(meters.into_values().collect())
}

fn merge_and_save(path: &Path, fresh: &[(&str, Value)]) -> Result<()> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    let name = path
        .file_name()
        .context("price source path has no file name")?;
    let lock_path = parent.join(format!(".{}.lock", name.to_string_lossy()));
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(lock_path)?;
    lock.lock()?;
    let mut snapshot = match fs::read(path) {
        Ok(bytes) => {
            serde_json::from_slice(&bytes).context("invalid existing price-sources.json")?
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            json!({"schema": 1, "sources": {}})
        }
        Err(error) => return Err(error).context("reading price-sources.json"),
    };
    ensure!(snapshot["schema"] == 1, "invalid price-sources.json schema");
    let sources = snapshot["sources"]
        .as_object_mut()
        .context("price-sources.json has no sources map")?;
    for (id, source) in fresh {
        let mut source = source.clone();
        if let Some(existing) = sources.get(*id) {
            for field in ["name", "kind"] {
                if let Some(value) = existing.get(field) {
                    source[field] = value.clone();
                }
            }
        }
        sources.insert((*id).to_owned(), source);
    }
    suppliers::normalize(&snapshot, [&Value::Null; 2], &Value::Null, &Value::Null)
        .context("validating collected supplier prices")?;
    let temporary = parent.join(format!(
        ".{}.{}.tmp",
        name.to_string_lossy(),
        std::process::id()
    ));
    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&temporary)?;
    let result = (|| -> Result<()> {
        serde_json::to_writer(&mut file, &snapshot)?;
        file.write_all(b"\n")?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temporary, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refreshing_one_supplier_keeps_other_sources_and_pricing_details() -> Result<()> {
        let directory = std::env::temp_dir().join(format!(
            "fastllm-collect-{}-{}",
            std::process::id(),
            fastllm_core::clock::unix_millis(),
        ));
        fs::create_dir(&directory)?;
        let path = directory.join("price-sources.json");
        let existing = json!({
            "schema": 1,
            "sources": {
                "openrouter": {"name": "OpenRouter", "status": "current", "quotes": [
                    {"model": "vendor/old", "pricing": {"prompt": "0.000001"}}
                ]},
                "vercel": {"status": "current", "quotes": [
                    {"model": "vendor/kept", "pricing": {"input": "0.000001"}}
                ]}
            }
        });
        fs::write(&path, serde_json::to_vec(&existing)?)?;
        let (_, new_model) = gateway_quote(&json!({
            "id": "vendor/new",
            "pricing": {"prompt": "0.000002", "input_cache_read": "0.00000025",
                        "overrides": [{"prompt": "0.000001", "utc_days": ["sunday"]}]},
            "architecture": {"input_modalities": ["text", "image"]},
        }))?
        .context("new model was skipped")?;
        let fresh = json!({"status": "current", "quotes": [new_model]});
        merge_and_save(&path, &[("openrouter", fresh)])?;
        let updated: Value = serde_json::from_slice(&fs::read(&path)?)?;
        assert_eq!(updated["sources"]["vercel"], existing["sources"]["vercel"]);
        let row = &updated["sources"]["openrouter"]["quotes"][0];
        assert_eq!(updated["sources"]["openrouter"]["name"], "OpenRouter");
        assert_eq!(row["model"], "vendor/new");
        assert_eq!(
            row["pricing"]["overrides"][0]["utc_days"],
            json!(["sunday"])
        );
        let output = suppliers::normalize(&updated, [&Value::Null; 2], &Value::Null, &Value::Null)?;
        assert_eq!(
            output["openrouter"]["quotes"][0]["capabilities"],
            json!(["cache", "vision"])
        );
        assert!(merge_and_save(&path, &[("openrouter", json!({"status": "current"}))]).is_err());
        assert_eq!(serde_json::from_slice::<Value>(&fs::read(&path)?)?, updated);
        fs::remove_dir_all(directory)?;
        Ok(())
    }
}
