//! `/api/admin/prices`: the effective rates and administrator overrides.
//!
//! Token prices are integer micro-USD per million tokens on the wire, the
//! same as in the database. Every change reloads the billing snapshot
//! before responding and is audited.

use std::sync::Arc;

use axum::Json;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use axum::http::{StatusCode, header};
use axum::response::IntoResponse;
use fastllm_core::catalog::{self, Info};
use fastllm_core::pricing::{Extras, Price, PriceTier, ServiceTierPrice};
use fastllm_protocol::relay::ServiceTier;
use serde::{Deserialize, Serialize};

use super::error::store_error;
use super::{Admin, AdminError, audit, snapshot};
use crate::state::AppState;

pub(super) mod model_table;

/// A model's price. Token prices are micro-USD per million tokens.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub(crate) struct ModelPrice {
    model: String,
    input: i64,
    output: i64,
    /// `null`: cache reads cost the input price.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    cache_read: Option<i64>,
    /// `null`: cache writes cost the input price.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    cache_write: Option<i64>,
    /// Cache writes with long retention (Anthropic 1 hour, OpenAI 12
    /// hours). `null`: they cost the cache write price.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    cache_write_long: Option<i64>,
    /// Flat micro-USD per request, added to the token cost.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional))]
    per_request: Option<i64>,
    /// Long-context tiers of the standard prices. Omitted on `PUT`: none.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional))]
    tiers: Option<Vec<ModelPriceTier>>,
    /// Prices at `flex`, `priority` and `ultrafast`. A request asking for
    /// a tier missing here is refused. Omitted on `PUT`: none.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional))]
    service_tiers: Option<Vec<ModelServiceTierPrice>>,
    /// Anthropic fast mode: every token price times this, in parts per
    /// million (2 000 000 is 2x). `null`: fast requests are refused.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    fast_ratio: Option<i64>,
    /// Audio input, audio output and cached audio, per million tokens.
    /// `null`: the text price.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    input_audio: Option<i64>,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    output_audio: Option<i64>,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    cache_read_audio: Option<i64>,
    /// Reasoning tokens; `null`: the output price.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    reasoning: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    input_image: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    output_image: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    cache_read_image: Option<i64>,
    /// micro-USD per web search. `null`: requests that turn web search on
    /// are refused.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    web_search: Option<i64>,
    /// Gemini 2.x: one search charge per grounded request.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional))]
    web_search_per_request: Option<bool>,
    /// DeepSeek's off-peak rates from the official catalog. Ignored on `PUT`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    off_peak: Option<ModelOffPeakPrice>,
    /// Standalone DeepSeek endpoint prices, for reference. Ignored on `PUT`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    tool_prices: Option<ModelToolPrices>,
    /// Supplier Batch API reference rates. Ignored on `PUT`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    batch_rates: Option<Vec<ModelBatchRate>>,
    /// Data-source comparison for the catalog rate. Ignored on `PUT`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    price_evidence: Option<ModelPriceEvidence>,
    /// Original CNY rates for display. USD fields continue to represent the ledger.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    cny_rates: Option<Box<ModelPrice>>,
    /// Where the price comes from. Ignored on `PUT`: a saved price is
    /// always the administrator's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    source: Option<PriceSource>,
    /// For a bundled price: whose price list it is from, the maker's own
    /// API (`openai`, `google`, `dashscope`, …) or the cloud reselling it
    /// (`bedrock`). Ignored on `PUT`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    price_setter: Option<String>,
    /// When the model was released (`YYYY-MM-DD` or `YYYY-MM`), when the
    /// bundled catalog knows; for sorting. Ignored on `PUT`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    release_date: Option<String>,
    /// What the model can do, when the bundled catalog knows: `vision`,
    /// `tools`, `reasoning`, `json`, `cache`, `search`, `pdf`, `audio`,
    /// `video`, in that order. For display only. Ignored on `PUT`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    capabilities: Option<Vec<String>>,
    /// The model's context window in tokens, when the bundled catalog
    /// knows. Ignored on `PUT`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional, type = "number"))]
    max_input_tokens: Option<u64>,
    /// The most tokens the model writes in one answer, when the bundled
    /// catalog knows. Ignored on `PUT`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional, type = "number"))]
    max_output_tokens: Option<u64>,
}

/// Off-peak token prices in micro-USD per million tokens.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct ModelOffPeakPrice {
    input: i64,
    output: i64,
    cache_read: i64,
    peak_hours: [[u8; 2]; 2],
}

/// Standalone tool prices in micro-USD per thousand successful requests.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct ModelToolPrices {
    search: i64,
    fetch: i64,
}

/// A Batch reference band in micro-USD per million tokens.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct ModelBatchRate {
    #[cfg_attr(feature = "ts", ts(type = "number | null"))]
    above_tokens: Option<u64>,
    rates: std::collections::BTreeMap<String, i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct ModelPriceEvidence {
    litellm_model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    models_dev: Option<ModelPriceComparison>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct ModelPriceComparison {
    provider: String,
    model: String,
    #[cfg_attr(
        feature = "ts",
        ts(type = "\"match\" | \"conflict\" | \"off_peak\" | \"incomplete\"")
    )]
    result: catalog::ComparisonResult,
    primary_rates: std::collections::BTreeMap<String, i64>,
    rates: std::collections::BTreeMap<String, i64>,
    differences: Vec<String>,
    supplemented: Vec<String>,
}

impl From<&catalog::PriceEvidence> for ModelPriceEvidence {
    fn from(evidence: &catalog::PriceEvidence) -> Self {
        Self {
            litellm_model: evidence.litellm_model.clone(),
            models_dev: evidence
                .models_dev
                .as_ref()
                .map(|check| ModelPriceComparison {
                    provider: check.provider.clone(),
                    model: check.model.clone(),
                    result: check.result,
                    primary_rates: check.primary_rates.clone(),
                    rates: check.rates.clone(),
                    differences: check.differences.clone(),
                    supplemented: check.supplemented.clone(),
                }),
        }
    }
}
/// Where a model's price comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub(crate) enum PriceSource {
    /// Set by the administrator, for a model the catalog does not price.
    Custom,
    /// Set by the administrator in place of the catalog's price: deleting
    /// it restores the catalog's.
    Override,
    /// The bundled official price, used while the model has no custom one.
    Builtin,
}

/// Prices for a request whose input (uncached + cache read + cache write)
/// is above `above_tokens`. The highest such tier replaces every token
/// price; missing cache prices fall back within the tier.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub(crate) struct ModelPriceTier {
    above_tokens: i64,
    input: i64,
    output: i64,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    cache_read: Option<i64>,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    cache_write: Option<i64>,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    cache_write_long: Option<i64>,
    /// Audio input, audio output and cached audio, per million tokens.
    /// `null`: the text price.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    input_audio: Option<i64>,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    output_audio: Option<i64>,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    cache_read_audio: Option<i64>,
    /// Reasoning tokens; `null`: the output price.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    reasoning: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    input_image: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    output_image: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    cache_read_image: Option<i64>,
}

/// A model's prices at one non-standard service tier.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub(crate) struct ModelServiceTierPrice {
    /// `flex`, `priority` or `ultrafast`.
    tier: String,
    input: i64,
    output: i64,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    cache_read: Option<i64>,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    cache_write: Option<i64>,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    cache_write_long: Option<i64>,
    /// Audio input, audio output and cached audio, per million tokens.
    /// `null`: the text price.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    input_audio: Option<i64>,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    output_audio: Option<i64>,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    cache_read_audio: Option<i64>,
    /// Reasoning tokens; `null`: the output price.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    reasoning: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    input_image: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    output_image: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    cache_read_image: Option<i64>,
    /// This tier's long-context tiers.
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(optional))]
    tiers: Option<Vec<ModelPriceTier>>,
}

impl From<PriceTier> for ModelPriceTier {
    fn from(t: PriceTier) -> Self {
        Self {
            above_tokens: t.above_tokens,
            input: t.input,
            output: t.output,
            cache_read: t.cache_read,
            cache_write: t.cache_write,
            cache_write_long: t.cache_write_long,
            input_audio: t.extras.input_audio,
            output_audio: t.extras.output_audio,
            cache_read_audio: t.extras.cache_read_audio,
            reasoning: t.extras.reasoning,
            input_image: t.extras.input_image,
            output_image: t.extras.output_image,
            cache_read_image: t.extras.cache_read_image,
        }
    }
}

impl From<ModelPriceTier> for PriceTier {
    fn from(t: ModelPriceTier) -> Self {
        Self {
            above_tokens: t.above_tokens,
            input: t.input,
            output: t.output,
            cache_read: t.cache_read,
            cache_write: t.cache_write,
            cache_write_long: t.cache_write_long,
            extras: Extras {
                input_audio: t.input_audio,
                output_audio: t.output_audio,
                cache_read_audio: t.cache_read_audio,
                reasoning: t.reasoning,
                input_image: t.input_image,
                output_image: t.output_image,
                cache_read_image: t.cache_read_image,
            },
        }
    }
}

impl ModelPrice {
    pub(super) fn with_source(mut self, source: PriceSource, info: Option<&Info>) -> Self {
        if let Some(info) = info {
            self.release_date.clone_from(&info.release_date);
            self.capabilities = (!info.capabilities.is_empty()).then(|| info.capabilities.clone());
            (self.max_input_tokens, self.max_output_tokens) =
                (info.max_input_tokens, info.max_output_tokens);
            if source != PriceSource::Custom {
                self.price_setter.clone_from(&info.price_setter);
            }
            if source == PriceSource::Builtin {
                self.price_evidence = info.price_evidence.as_ref().map(Into::into);
                self.cny_rates = info
                    .cny_quote
                    .as_ref()
                    .map(|quote| Box::new(quote.rates.clone().into()));
            }
            self.tool_prices = info.tool_prices.as_ref().map(|rates| ModelToolPrices {
                search: rates.search,
                fetch: rates.fetch,
            });
            self.batch_rates = (!info.batch_rates.is_empty()).then(|| {
                info.batch_rates
                    .iter()
                    .map(|band| ModelBatchRate {
                        above_tokens: band.above_tokens,
                        rates: band.rates.clone(),
                    })
                    .collect()
            });
        }
        self.source = Some(source);
        self
    }
}

impl From<Price> for ModelPrice {
    fn from(p: Price) -> Self {
        Self {
            model: p.model,
            input: p.input,
            output: p.output,
            cache_read: p.cache_read,
            cache_write: p.cache_write,
            cache_write_long: p.cache_write_long,
            per_request: Some(p.per_request),
            tiers: Some(p.tiers.into_iter().map(Into::into).collect()),
            service_tiers: Some(
                p.service_tiers
                    .into_iter()
                    .map(|s| ModelServiceTierPrice {
                        tier: s.tier.as_str().to_owned(),
                        input: s.input,
                        output: s.output,
                        cache_read: s.cache_read,
                        cache_write: s.cache_write,
                        cache_write_long: s.cache_write_long,
                        input_audio: s.extras.input_audio,
                        output_audio: s.extras.output_audio,
                        cache_read_audio: s.extras.cache_read_audio,
                        reasoning: s.extras.reasoning,
                        input_image: s.extras.input_image,
                        output_image: s.extras.output_image,
                        cache_read_image: s.extras.cache_read_image,
                        tiers: Some(s.tiers.into_iter().map(Into::into).collect()),
                    })
                    .collect(),
            ),
            fast_ratio: p.fast_ratio,
            input_audio: p.extras.input_audio,
            output_audio: p.extras.output_audio,
            cache_read_audio: p.extras.cache_read_audio,
            reasoning: p.extras.reasoning,
            input_image: p.extras.input_image,
            output_image: p.extras.output_image,
            cache_read_image: p.extras.cache_read_image,
            web_search: p.web_search,
            web_search_per_request: Some(p.web_search_per_request),
            off_peak: p.off_peak.map(|rates| ModelOffPeakPrice {
                input: rates.input,
                output: rates.output,
                cache_read: rates.cache_read,
                peak_hours: rates.peak_hours,
            }),
            tool_prices: None,
            batch_rates: None,
            price_evidence: None,
            cny_rates: None,
            source: None,
            price_setter: None,
            release_date: None,
            capabilities: None,
            max_input_tokens: None,
            max_output_tokens: None,
        }
    }
}

impl TryFrom<ModelPrice> for Price {
    type Error = AdminError;

    fn try_from(p: ModelPrice) -> Result<Self, AdminError> {
        let service_tiers = p
            .service_tiers
            .unwrap_or_default()
            .into_iter()
            .map(|s| {
                let tier = ServiceTier::from_name(&s.tier)
                    .filter(|t| *t != ServiceTier::Standard)
                    .ok_or_else(|| {
                        AdminError::BadRequest(format!(
                            "service tier must be flex, priority or ultrafast, not `{}`",
                            s.tier
                        ))
                    })?;
                Ok(ServiceTierPrice {
                    tier,
                    input: s.input,
                    output: s.output,
                    cache_read: s.cache_read,
                    cache_write: s.cache_write,
                    cache_write_long: s.cache_write_long,
                    extras: Extras {
                        input_audio: s.input_audio,
                        output_audio: s.output_audio,
                        cache_read_audio: s.cache_read_audio,
                        reasoning: s.reasoning,
                        input_image: s.input_image,
                        output_image: s.output_image,
                        cache_read_image: s.cache_read_image,
                    },
                    tiers: s
                        .tiers
                        .unwrap_or_default()
                        .into_iter()
                        .map(Into::into)
                        .collect(),
                })
            })
            .collect::<Result<_, AdminError>>()?;
        Ok(Self {
            model: p.model,
            input: p.input,
            output: p.output,
            cache_read: p.cache_read,
            cache_write: p.cache_write,
            cache_write_long: p.cache_write_long,
            per_request: p.per_request.unwrap_or(0),
            tiers: p
                .tiers
                .unwrap_or_default()
                .into_iter()
                .map(Into::into)
                .collect(),
            service_tiers,
            fast_ratio: p.fast_ratio,
            extras: Extras {
                input_audio: p.input_audio,
                output_audio: p.output_audio,
                cache_read_audio: p.cache_read_audio,
                reasoning: p.reasoning,
                input_image: p.input_image,
                output_image: p.output_image,
                cache_read_image: p.cache_read_image,
            },
            web_search: p.web_search,
            web_search_per_request: p.web_search_per_request.unwrap_or(false),
            off_peak: None,
        })
    }
}

/// `GET /api/admin/prices`: the custom prices, then, when the built-in
/// catalog is on, its prices for the models without one, by model.
pub(super) async fn list_prices(
    _: Admin,
    State(st): State<Arc<AppState>>,
) -> Result<impl IntoResponse, AdminError> {
    Ok((
        [(header::CACHE_CONTROL, "no-store")],
        Json(effective_prices(&st).await?),
    ))
}

async fn effective_prices(st: &AppState) -> Result<Vec<ModelPrice>, AdminError> {
    let custom = st.store().pricing().prices().await.map_err(store_error)?;
    let (_, installed) = st.store().pricing().catalog().await.map_err(store_error)?;
    let mut out: Vec<ModelPrice> = Vec::with_capacity(custom.len());
    let mut seen = std::collections::HashSet::new();
    let on = st.builtin_prices();
    let catalog: std::collections::HashMap<_, _> = installed
        .iter()
        .flatten()
        .map(|e| (e.price.model.as_str(), (&e.price, Some(&e.info))))
        .collect();
    for p in custom {
        seen.insert(p.model.clone());
        let source = if on && catalog.contains_key(p.model.as_str()) {
            PriceSource::Override
        } else {
            PriceSource::Custom
        };
        let info = catalog.get(p.model.as_str()).and_then(|(_, info)| *info);
        out.push(ModelPrice::from(p).with_source(source, info));
    }
    if on {
        out.extend(
            catalog
                .values()
                .filter(|(p, _)| !seen.contains(&p.model))
                .map(|(p, info)| {
                    ModelPrice::from((*p).clone()).with_source(PriceSource::Builtin, *info)
                }),
        );
    }
    out.sort_by(|a, b| a.model.cmp(&b.model));
    Ok(out)
}

/// `PUT /api/admin/prices`: creates or replaces one model's price.
pub(super) async fn put_price(
    who: Admin,
    State(st): State<Arc<AppState>>,
    body: Result<Json<ModelPrice>, JsonRejection>,
) -> Result<Json<ModelPrice>, AdminError> {
    let Json(body) = body.map_err(|e| AdminError::BadRequest(e.body_text()))?;
    let billing = st.store().pricing();
    let before = billing
        .prices()
        .await
        .map_err(store_error)?
        .into_iter()
        .find(|p| p.model == body.model.trim())
        .map(ModelPrice::from);
    let price = Price::try_from(body)?;
    billing.set_price(&price).await.map_err(store_error)?;
    super::reload_billing(&st).await?;
    let view = ModelPrice::from(price);
    audit(
        &st,
        &who,
        "price.set",
        "price",
        None,
        before.as_ref().and_then(snapshot),
        snapshot(&view),
    )
    .await;
    Ok(Json(view))
}

pub(super) async fn delete_price(
    who: Admin,
    State(st): State<Arc<AppState>>,
    Path(model): Path<String>,
) -> Result<StatusCode, AdminError> {
    let billing = st.store().pricing();
    let before = billing
        .prices()
        .await
        .map_err(store_error)?
        .into_iter()
        .find(|p| p.model == model)
        .map(ModelPrice::from);
    billing.delete_price(&model).await.map_err(store_error)?;
    super::reload_billing(&st).await?;
    audit(
        &st,
        &who,
        "price.delete",
        "price",
        None,
        before.as_ref().and_then(snapshot),
        None,
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}
