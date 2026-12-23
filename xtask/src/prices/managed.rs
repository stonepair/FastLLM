//! Compiles reviewed prices and keeps original CNY rates alongside USD estimates.

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

const DEFAULT_CNY_RATE: &str = include_str!("../../data/cny-rates.json");
const DEFAULT_PRICES: &str = include_str!("../../data/official-prices.json");

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PriceTable {
    schema: u32,
    prices: Vec<Quote>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Quote {
    provider: String,
    model: String,
    source_url: String,
    reviewed_at: String,
    release_date: Option<String>,
    max_input_tokens: Option<u64>,
    max_output_tokens: Option<u64>,
    #[serde(default)]
    capabilities: Vec<String>,
    #[serde(default)]
    currency: Currency,
    #[serde(alias = "usd_per_million_tokens")]
    rates_per_million_tokens: TokenRates,
    #[serde(alias = "off_peak_usd_per_million_tokens")]
    off_peak_rates_per_million_tokens: Option<TokenRates>,
    long_context: Option<LongContextRates>,
    priority: Option<PriorityRates>,
    standalone_tools_usd_per_thousand_calls: Option<ToolRates>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TokenRates {
    input: String,
    output: String,
    cache_read: Option<String>,
    cache_write: Option<String>,
    cache_write_long: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LongContextRates {
    above_input_tokens: u32,
    #[serde(alias = "usd_per_million_tokens")]
    rates_per_million_tokens: TokenRates,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PriorityRates {
    rates_per_million_tokens: TokenRates,
    long_context: Option<LongContextRates>,
}

#[derive(Clone, Copy, Default, Deserialize)]
enum Currency {
    #[default]
    #[serde(rename = "USD")]
    Usd,
    #[serde(rename = "CNY")]
    Cny,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct CnyRate {
    cny_per_usd: String,
    date: String,
    source_url: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ToolRates {
    search: String,
    fetch: String,
}

const CFETS_RATES: &str = "https://www.chinamoney.com.cn/r/cms/www/chinamoney/data/fx/ccpr.json";

fn parse_cfets_rate(body: &str) -> Result<CnyRate> {
    let data: Value = serde_json::from_str(body)?;
    let time = data["data"]["lastDate"]
        .as_str()
        .context("missing CFETS quote date")?;
    let date = catalog_date(time.split_whitespace().next().unwrap_or_default())?;
    let records = data["records"]
        .as_array()
        .context("missing CFETS currency records")?;
    let [record] = records
        .iter()
        .filter(|row| row["vrtEName"] == "USD/CNY")
        .collect::<Vec<_>>()[..]
    else {
        anyhow::bail!("expected exactly one CFETS USD/CNY rate");
    };
    let price = record["price"]
        .as_str()
        .context("missing CFETS USD/CNY rate")?;
    ensure!(
        u32::try_from(micro_units(price)?)? > 0,
        "invalid CFETS USD/CNY rate"
    );
    Ok(CnyRate {
        cny_per_usd: price.to_owned(),
        date: date.to_string(),
        source_url: CFETS_RATES.to_owned(),
    })
}

pub(crate) fn collect_cny_rate(path: &std::path::Path) -> Result<()> {
    let body = reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_secs(20))
        .build()?
        .get(CFETS_RATES)
        .send()?
        .error_for_status()?
        .text()?;
    let rate = parse_cfets_rate(&body)?;
    if path.exists() {
        let previous: CnyRate = serde_json::from_str(&std::fs::read_to_string(path)?)?;
        ensure!(
            catalog_date(&rate.date)? >= catalog_date(&previous.date)?,
            "CFETS returned an older quote"
        );
    }
    let mut output = serde_json::to_string_pretty(&rate)?;
    output.push('\n');
    use std::io::Write;
    let temp = path.with_extension(format!("json.{}.tmp", std::process::id()));
    let mut file = std::fs::File::create_new(&temp)?;
    let write = file
        .write_all(output.as_bytes())
        .and_then(|()| file.sync_all());
    drop(file);
    if let Err(error) = write.and_then(|()| std::fs::rename(&temp, path)) {
        let _ = std::fs::remove_file(&temp);
        return Err(error.into());
    }
    eprintln!("CFETS {} USD/CNY {}", rate.date, rate.cny_per_usd);
    Ok(())
}

impl TokenRates {
    fn to_catalog_rates(&self, cny_per_usd: Option<u32>) -> Result<Map<String, Value>> {
        let mut values = Map::new();
        for (key, amount) in [
            ("input_cost_per_token", Some(self.input.as_str())),
            ("output_cost_per_token", Some(self.output.as_str())),
            ("cache_read_input_token_cost", self.cache_read.as_deref()),
            (
                "cache_creation_input_token_cost",
                self.cache_write.as_deref(),
            ),
            (
                "cache_creation_input_token_cost_above_1hr",
                self.cache_write_long.as_deref(),
            ),
        ] {
            if let Some(amount) = amount {
                let micro =
                    micro_units(amount).with_context(|| format!("invalid rate for {key}"))?;
                // Round the USD estimate up so admission reserves enough for native settlement.
                let micro = cny_per_usd.map_or(micro as u128, |rate| {
                    (micro as u128 * 1_000_000).div_ceil(u128::from(rate))
                });
                // A micro-dollar per million tokens is 10^-12 dollars per token.
                values.insert(key.into(), format!("{micro}e-12").parse::<Value>()?);
            }
        }
        Ok(values)
    }
}

impl Quote {
    fn to_catalog_row(&self, cny_per_usd: Option<u32>) -> Result<Value> {
        ensure!(
            !self.provider.is_empty()
                && self.provider.bytes().all(|byte| {
                    byte.is_ascii_lowercase()
                        || byte.is_ascii_digit()
                        || matches!(byte, b'-' | b'_')
                }),
            "invalid provider ID"
        );
        let url = reqwest::Url::parse(&self.source_url).context("invalid source URL")?;
        ensure!(
            url.scheme() == "https"
                && url.host_str().is_some()
                && url.username().is_empty()
                && url.password().is_none(),
            "source_url must be an HTTPS price page"
        );
        let reviewed_at = catalog_date(&self.reviewed_at).context("invalid review date")?;
        let mut row = self
            .rates_per_million_tokens
            .to_catalog_rates(cny_per_usd)?;
        if let Some(tier) = &self.long_context {
            ensure!(
                tier.above_input_tokens > 0 && tier.above_input_tokens.is_multiple_of(1000),
                "long-context threshold must be a positive multiple of 1000 tokens"
            );
            ensure!(
                self.off_peak_rates_per_million_tokens.is_none(),
                "long-context and off-peak rates cannot be combined"
            );
            ensure!(
                tier.rates_per_million_tokens.cache_write_long.is_none(),
                "long-context tiers do not support a separate long cache-write rate"
            );
            let threshold = tier.above_input_tokens / 1000;
            for (key, rate) in tier
                .rates_per_million_tokens
                .to_catalog_rates(cny_per_usd)?
            {
                row.insert(format!("{key}_above_{threshold}k_tokens"), rate);
            }
        }
        if let Some(priority) = &self.priority {
            ensure!(
                self.off_peak_rates_per_million_tokens.is_none(),
                "priority and off-peak rates cannot be combined"
            );
            for (key, rate) in priority
                .rates_per_million_tokens
                .to_catalog_rates(cny_per_usd)?
            {
                row.insert(format!("{key}_priority"), rate);
            }
            if let Some(tier) = &priority.long_context {
                ensure!(
                    tier.above_input_tokens > 0 && tier.above_input_tokens.is_multiple_of(1000),
                    "priority threshold must be a positive multiple of 1000 tokens"
                );
                ensure!(
                    tier.rates_per_million_tokens.cache_write_long.is_none(),
                    "long-context tiers do not support a separate long cache-write rate"
                );
                let threshold = tier.above_input_tokens / 1000;
                for (key, rate) in tier
                    .rates_per_million_tokens
                    .to_catalog_rates(cny_per_usd)?
                {
                    row.insert(format!("{key}_above_{threshold}k_tokens_priority"), rate);
                }
            }
        }
        row.insert("mode".into(), "chat".into());
        row.insert("litellm_provider".into(), self.provider.as_str().into());
        row.insert("price_setter".into(), self.provider.as_str().into());
        row.insert(
            "capabilities".into(),
            serde_json::to_value(&self.capabilities)?,
        );
        for (key, limit) in [
            ("max_input_tokens", self.max_input_tokens),
            ("max_output_tokens", self.max_output_tokens),
        ] {
            if let Some(limit) = limit {
                ensure!(limit > 0, "{key} must be positive");
                row.insert(key.into(), limit.into());
            }
        }
        if let Some(date) = &self.release_date {
            let date = catalog_date(date).context("invalid release date")?;
            ensure!(date <= reviewed_at, "release date is after the review date");
            row.insert("release_date".into(), date.to_string().into());
        }
        if let Some(rates) = &self.off_peak_rates_per_million_tokens {
            ensure!(
                fastllm_core::catalog::supports_deepseek_schedule(
                    Some(&self.provider),
                    &self.model,
                ) && rates.cache_read.is_some()
                    && rates.cache_write.is_none()
                    && rates.cache_write_long.is_none(),
                "the DeepSeek off-peak tariff needs input, output, and cache-read rates"
            );
            row.insert(
                "off_peak_pricing".into(),
                rates.to_catalog_rates(cny_per_usd)?.into(),
            );
        }
        if let Some(tools) = &self.standalone_tools_usd_per_thousand_calls {
            ensure!(
                self.provider == "deepseek",
                "standalone tool tariffs currently support DeepSeek"
            );
            row.insert(
                "tool_prices".into(),
                serde_json::json!({
                    "search": micro_units(&tools.search).context("invalid standalone Search price")?,
                    "fetch": micro_units(&tools.fetch).context("invalid standalone Fetch price")?,
                }),
            );
        }
        Ok(row.into())
    }
}

fn catalog_date(text: &str) -> Result<chrono::NaiveDate> {
    let date = chrono::NaiveDate::parse_from_str(text, "%Y-%m-%d")?;
    ensure!(
        text.len() == 10 && date.to_string() == text,
        "expected YYYY-MM-DD"
    );
    Ok(date)
}

fn micro_units(amount: &str) -> Result<i64> {
    let (whole, fraction) = amount.split_once('.').unwrap_or((amount, ""));
    ensure!(
        !whole.is_empty()
            && whole.bytes().all(|byte| byte.is_ascii_digit())
            && fraction.len() <= 6
            && fraction.bytes().all(|byte| byte.is_ascii_digit())
            && (!amount.contains('.') || !fraction.is_empty()),
        "expected a nonnegative decimal with up to six fractional digits"
    );
    let padded = format!("{whole}{fraction:0<6}");
    Ok(padded.parse()?)
}

pub(super) fn rows(input: Option<&str>, provider: Option<&str>) -> Result<Map<String, Value>> {
    let rate = std::env::var_os("FASTLLM_CNY_RATES")
        .map(std::fs::read_to_string)
        .transpose()
        .context("reading FASTLLM_CNY_RATES")?;
    rows_with_rate(input, provider, rate.as_deref().unwrap_or(DEFAULT_CNY_RATE))
}

fn rows_with_rate(
    input: Option<&str>,
    provider: Option<&str>,
    rate_json: &str,
) -> Result<Map<String, Value>> {
    let table: PriceTable =
        serde_json::from_str(input.unwrap_or(DEFAULT_PRICES)).context("reading reviewed prices")?;
    ensure!(
        table.schema == 1 && !table.prices.is_empty(),
        "expected a nonempty price table with schema 1"
    );
    let mut rows = Map::new();
    for quote in table.prices {
        let context = format!("reviewed price for {}/{}", quote.provider, quote.model);
        let row = (|| {
            let Currency::Cny = quote.currency else {
                return quote.to_catalog_row(None);
            };
            ensure!(
                quote.standalone_tools_usd_per_thousand_calls.is_none(),
                "CNY quotes cannot include USD standalone tool rates"
            );
            let rate: CnyRate =
                serde_json::from_str(rate_json).context("reading CNY reference rate")?;
            let date = catalog_date(&rate.date).context("invalid exchange rate date")?;
            let micros = u32::try_from(micro_units(&rate.cny_per_usd)?)?;
            ensure!(micros > 0, "CNY exchange rate must be positive");
            let source = reqwest::Url::parse(&rate.source_url)?;
            ensure!(
                source.scheme() == "https"
                    && source.host_str().is_some()
                    && source.username().is_empty()
                    && source.password().is_none(),
                "invalid exchange rate source"
            );
            let native = quote.to_catalog_row(None)?;
            let document = fastllm_core::catalog::Document::from_litellm(
                &serde_json::to_string(&Map::from_iter([(quote.model.clone(), native)]))?,
                date.to_string(),
            )
            .map_err(anyhow::Error::msg)?;
            let original = document
                .models
                .into_iter()
                .next()
                .context("missing native price")?
                .price;
            let mut converted = quote.to_catalog_row(Some(micros))?;
            converted["cny_quote"] = serde_json::to_value(fastllm_core::catalog::CnyQuote {
                cny_per_usd_micros: micros,
                rate_date: rate.date,
                rate_source: rate.source_url,
                price_source: quote.source_url.clone(),
                rates: original,
            })?;
            Ok(converted)
        })()
        .with_context(|| context.clone())?;
        ensure!(
            !rows.contains_key(&quote.model),
            "multiple default billing quotes for {}; select one provider in the reviewed table",
            quote.model
        );
        rows.insert(quote.model, row);
    }
    if let Some(provider) = provider {
        rows.retain(|_, row| row["price_setter"] == provider);
        ensure!(!rows.is_empty(), "no reviewed quotes for {provider}");
    }
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_exact_cfets_currency_pair() -> Result<()> {
        let quote = parse_cfets_rate(
            r#"{
            "data":{"lastDate":"2026-12-23 9:15"},
            "records":[{"vrtEName":"EUR/CNY","price":"7.1768"},{"vrtEName":"USD/CNY","price":"6.7081"}]
        }"#,
        )?;
        assert_eq!(quote.cny_per_usd, "6.7081");
        assert_eq!(quote.date, "2026-12-23");
        assert!(parse_cfets_rate(r#"{"records":[]}"#).is_err());
        Ok(())
    }

    #[test]
    fn reviewed_rates_compile_without_losing_units_or_optional_rates() -> Result<()> {
        let rows = rows_with_rate(None, None, DEFAULT_CNY_RATE)?;
        let compiled = fastllm_core::catalog::Document::from_litellm(
            &serde_json::to_string(&rows)?,
            "2026-12-23".into(),
        )
        .map_err(anyhow::Error::msg)?;
        let model = |id| {
            compiled
                .models
                .iter()
                .find(|entry| entry.price.model == id)
                .with_context(|| format!("missing reviewed price for {id}"))
        };
        let deepseek = model("deepseek-v4-pro")?;
        let kimi = model("kimi-k2.7-code")?;
        let highspeed = model("kimi-k2.7-code-highspeed")?;
        let minimax_flash = model("DeepSeek-Flash")?;
        assert_eq!(minimax_flash.info.price_setter.as_deref(), Some("minimax"));
        assert_eq!(minimax_flash.price.input, 300_000);
        let minimax_off_peak = minimax_flash
            .price
            .off_peak
            .as_ref()
            .context("missing MiniMax off-peak rates")?;
        assert_eq!(
            (
                minimax_off_peak.input,
                minimax_off_peak.output,
                minimax_off_peak.cache_read
            ),
            (150_000, 600_000, 3_000)
        );
        let m3 = model("MiniMax-M3")?;
        assert_eq!(m3.price.tiers[0].input, 600_000);
        let priority = &m3.price.service_tiers[0];
        assert_eq!(priority.input, 450_000);
        assert_eq!(priority.tiers[0].input, 900_000);
        assert_eq!(priority.tiers[0].above_tokens, 512_000);
        let turbo = model("glm-5-turbo")?;
        let tier = turbo
            .price
            .tiers
            .first()
            .context("missing GLM-5-Turbo long-context rate")?;
        assert_eq!(tier.above_tokens, 32_000);
        assert_eq!(tier.input, 1_043_515);
        assert_eq!(
            turbo.info.cny_quote.as_ref().unwrap().rates.input,
            5_000_000
        );
        let off_peak = deepseek
            .price
            .off_peak
            .as_ref()
            .context("missing off-peak rates")?;
        assert_eq!(
            (
                deepseek.price.input,
                deepseek.price.output,
                deepseek.price.cache_read
            ),
            (1_320_000, 3_960_000, Some(44_000))
        );
        assert_eq!(
            (off_peak.input, off_peak.output, off_peak.cache_read),
            (660_000, 1_980_000, 22_000)
        );
        assert_eq!(
            deepseek.info.tool_prices.as_ref().map(|tools| tools.search),
            Some(750_000)
        );
        assert_eq!(deepseek.price.web_search, None);
        assert_eq!(
            (kimi.price.input, highspeed.price.input),
            (950_000, 1_900_000)
        );
        assert_eq!(highspeed.price.cache_write, None);
        assert_eq!(micro_units("0.000000")?, 0);
        assert!(micro_units("0.0000001").is_err());
        assert!(micro_units("-1").is_err());
        Ok(())
    }

    #[test]
    fn rejects_multiple_default_quotes_for_the_same_model() -> Result<()> {
        let mut table: Value = serde_json::from_str(DEFAULT_PRICES)?;
        let prices = table["prices"]
            .as_array_mut()
            .context("missing reviewed prices")?;
        let mut duplicate = prices[0].clone();
        duplicate["provider"] = "dashscope".into();
        duplicate
            .as_object_mut()
            .context("invalid quote")?
            .remove("off_peak_usd_per_million_tokens");
        duplicate
            .as_object_mut()
            .context("invalid quote")?
            .remove("standalone_tools_usd_per_thousand_calls");
        prices.push(duplicate);
        let error = rows(Some(&table.to_string()), None).expect_err("duplicate must fail");
        assert!(
            error
                .to_string()
                .contains("multiple default billing quotes")
        );
        Ok(())
    }
}
