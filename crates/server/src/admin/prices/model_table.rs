//! Resolves the prices displayed on the upstream and group model tabs.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, LazyLock};

use axum::Json;
use axum::extract::{Path, State};
use fastllm_store::UpstreamRecord;
use serde::{Deserialize, Serialize};

use super::{Admin, AdminError, AppState, ModelPrice, PriceSource, effective_prices, store_error};
use crate::admin::price_catalog::supplier_quotes;

const ONE: i64 = 1_000_000;
const BEIJING: &str = "dashscope_cn";

// Historical model metadata and availability never enter the billing catalog.
// Status source: https://help.aliyun.com/zh/model-studio/model-depreciation
static BEIJING_LEGACY: LazyLock<HashMap<String, LegacyModel>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("dashscope_legacy.json"))
        .expect("valid bundled Beijing model metadata")
});

#[derive(Deserialize)]
struct LegacyModel {
    release_date: Option<String>,
    context_tokens: Option<u64>,
    state: SupplierModelState,
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub(crate) enum SupplierModelState {
    Retired,
    ClosedToNewCalls,
}

#[derive(Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct ModelPriceTable {
    rows: Vec<ModelPriceTableRow>,
    /// Client model names with no gateway rate configured.
    without_gateway_price: Vec<String>,
}

#[derive(Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct ModelPriceTableRow {
    model: String,
    upstream_ids: Vec<i64>,
    release_date: Option<String>,
    #[cfg_attr(feature = "ts", ts(type = "number | null"))]
    context_tokens: Option<u64>,
    rates: ModelPriceRates,
}

#[derive(Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum ModelPriceRates {
    Gateway {
        price: Box<ModelPrice>,
    },
    Reference {
        supplier: String,
        quote: SupplierModelQuote,
    },
    Missing {
        unmatched: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        state: Option<SupplierModelState>,
    },
}

#[derive(Clone, Deserialize, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct SupplierModelQuote {
    model: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    release_date: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    source_model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional, type = "number"))]
    context_tokens: Option<u64>,
    #[serde(default)]
    capabilities: Vec<String>,
    rates: Vec<SupplierQuoteRate>,
}

#[derive(Clone, Deserialize, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct SupplierQuoteRate {
    kind: String,
    #[cfg_attr(
        feature = "ts",
        ts(type = "Record<string, string | number | boolean | string[] | null>")
    )]
    conditions: BTreeMap<String, serde_json::Value>,
    #[serde(flatten)]
    value: SupplierRateValue,
}

#[derive(Clone, Deserialize, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(untagged)]
enum SupplierRateValue {
    Amount {
        currency: QuoteCurrency,
        amount: String,
        unit: String,
    },
    Text {
        text: String,
    },
}

#[derive(Clone, Deserialize, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) enum QuoteCurrency {
    #[serde(rename = "USD")]
    Usd,
    #[serde(rename = "CNY")]
    Cny,
}

pub(in crate::admin) async fn upstream(
    _: Admin,
    State(st): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> Result<Json<ModelPriceTable>, AdminError> {
    let upstreams = st.upstreams().load_ids(&[id]).await.map_err(store_error)?;
    if upstreams.is_empty() {
        return Err(AdminError::NotFound(format!("upstream {id} not found")));
    }
    Ok(Json(load(&st, &upstreams, ONE).await?))
}

pub(in crate::admin) async fn group(
    _: Admin,
    State(st): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> Result<Json<ModelPriceTable>, AdminError> {
    let group = st
        .groups()
        .list()
        .await
        .map_err(store_error)?
        .into_iter()
        .find(|group| group.id == id)
        .ok_or_else(|| AdminError::NotFound(format!("group {id} not found")))?;
    let ids: Vec<_> = group
        .upstreams
        .iter()
        .map(|member| member.upstream)
        .collect();
    let upstreams = st.upstreams().load_ids(&ids).await.map_err(store_error)?;
    Ok(Json(load(&st, &upstreams, group.price_ratio).await?))
}

async fn load(
    st: &AppState,
    upstreams: &[UpstreamRecord],
    ratio: i64,
) -> Result<ModelPriceTable, AdminError> {
    if upstreams.is_empty() {
        return Ok(resolve([], &[], &HashMap::new(), ratio));
    }
    let channels: Vec<_> = upstreams
        .iter()
        .map(|upstream| (upstream, seller(&upstream.base_url)))
        .collect();
    let quotes = async {
        let mut quotes = HashMap::new();
        if channels.iter().any(|(_, seller)| *seller == Some(BEIJING)) {
            for value in supplier_quotes(st, BEIJING).await? {
                let quote: SupplierModelQuote =
                    serde_json::from_value(value).map_err(AdminError::internal)?;
                quotes.insert(quote.model.clone(), quote);
            }
        }
        Ok(quotes)
    };
    let (prices, quotes) = tokio::try_join!(effective_prices(st), quotes)?;
    let routes = channels.into_iter().flat_map(|(upstream, seller)| {
        upstream.models.iter().map(move |route| Route {
            channel: upstream.id,
            seller,
            model: &route.model,
            sent_as: route.upstream_model.as_deref().unwrap_or(&route.model),
        })
    });
    Ok(resolve(routes, &prices, &quotes, ratio))
}

struct Route<'a> {
    channel: i64,
    seller: Option<&'static str>,
    model: &'a str,
    sent_as: &'a str,
}

#[derive(Default)]
struct Offers<'a> {
    gateway: Vec<i64>,
    references: BTreeMap<&'a str, Vec<i64>>,
    legacy: BTreeMap<&'a str, Vec<i64>>,
    missing: Vec<i64>,
    missing_metadata: Option<&'a ModelPrice>,
}

fn resolve<'a>(
    routes: impl IntoIterator<Item = Route<'a>>,
    prices: &'a [ModelPrice],
    quotes: &HashMap<String, SupplierModelQuote>,
    ratio: i64,
) -> ModelPriceTable {
    let prices: HashMap<_, _> = prices
        .iter()
        .map(|price| (price.model.as_str(), price))
        .collect();
    let mut models = BTreeMap::<_, Offers>::new();
    for route in routes {
        let offers = models.entry(route.model).or_default();
        let price = prices.get(route.model).copied();
        if price.is_some_and(|price| applies(price, &route)) {
            offers.gateway.push(route.channel);
        } else if route.seller == Some(BEIJING) && BEIJING_LEGACY.contains_key(route.sent_as) {
            offers
                .legacy
                .entry(route.sent_as)
                .or_default()
                .push(route.channel);
        } else if route.seller == Some(BEIJING) && quotes.contains_key(route.sent_as) {
            offers
                .references
                .entry(route.sent_as)
                .or_default()
                .push(route.channel);
        } else {
            offers.missing.push(route.channel);
            offers.missing_metadata = offers
                .missing_metadata
                .or_else(|| prices.get(route.sent_as).copied());
        }
    }

    let mut table = ModelPriceTable {
        rows: Vec::new(),
        without_gateway_price: Vec::new(),
    };
    for (model, offers) in models {
        let price = prices.get(model).copied();
        if price.is_none() {
            table.without_gateway_price.push(model.into());
        }
        let mut add = |upstream_ids,
                       metadata: Option<&ModelPrice>,
                       release_date: Option<&str>,
                       context_tokens: Option<u64>,
                       rates| {
            table.rows.push(ModelPriceTableRow {
                model: model.into(),
                upstream_ids,
                release_date: release_date
                    .map(str::to_owned)
                    .or_else(|| metadata.and_then(|p| p.release_date.clone())),
                context_tokens: context_tokens
                    .or_else(|| metadata.and_then(|p| p.max_input_tokens)),
                rates,
            });
        };
        if let Some(price) = price.filter(|_| !offers.gateway.is_empty()) {
            let mut adjusted = price.clone();
            scale(&mut adjusted, ratio);
            add(
                offers.gateway,
                Some(price),
                None,
                None,
                ModelPriceRates::Gateway {
                    price: Box::new(adjusted),
                },
            );
        }
        for (sent_as, upstream_ids) in offers.references {
            let quote = &quotes[sent_as];
            add(
                upstream_ids,
                prices.get(sent_as).copied(),
                quote.release_date.as_deref(),
                quote.context_tokens,
                ModelPriceRates::Reference {
                    supplier: BEIJING.into(),
                    quote: quote.clone(),
                },
            );
        }
        for (sent_as, upstream_ids) in offers.legacy {
            let legacy = &BEIJING_LEGACY[sent_as];
            add(
                upstream_ids,
                prices.get(sent_as).copied(),
                legacy.release_date.as_deref(),
                legacy.context_tokens,
                ModelPriceRates::Missing {
                    unmatched: price.is_some(),
                    state: Some(legacy.state),
                },
            );
        }
        if !offers.missing.is_empty() {
            add(
                offers.missing,
                offers.missing_metadata,
                None,
                None,
                ModelPriceRates::Missing {
                    unmatched: price.is_some(),
                    state: None,
                },
            );
        }
    }
    table
}

fn applies(price: &ModelPrice, route: &Route<'_>) -> bool {
    if !matches!(price.source, Some(PriceSource::Builtin)) {
        return true;
    }
    route.sent_as == route.model
        && route.seller != Some(BEIJING)
        && route.seller.is_some_and(|seller| {
            let setter = match price.price_setter.as_deref() {
                Some("gemini") => Some("google"),
                Some("zhipu") => Some("zai"),
                Some("doubao") => Some("volcengine"),
                other => other,
            };
            setter == Some(seller)
        })
}

// Channel domains eligible for a bundled seller's rates. The specific
// Beijing endpoints take precedence over the wider Alibaba MaaS domain.
fn seller(base_url: &str) -> Option<&'static str> {
    let url = reqwest::Url::parse(base_url).ok()?;
    let host = url.host_str()?.trim_end_matches('.');
    if !matches!(url.scheme(), "https" | "http") {
        return None;
    }
    [
        (
            BEIJING,
            &["dashscope.aliyuncs.com", "cn-beijing.maas.aliyuncs.com"][..],
        ),
        (
            "dashscope",
            &["dashscope-intl.aliyuncs.com", "maas.aliyuncs.com"],
        ),
        ("openai", &["openai.com"]),
        ("anthropic", &["anthropic.com"]),
        ("google", &["generativelanguage.googleapis.com"]),
        ("azure", &["azure.com"]),
        ("bedrock", &["amazonaws.com", "api.aws"]),
        ("vertex", &["aiplatform.googleapis.com"]),
        ("xai", &["x.ai"]),
        ("nvidia", &["nvidia.com"]),
        ("ai21", &["ai21.com"]),
        ("mistral", &["mistral.ai"]),
        ("cohere", &["cohere.com", "cohere.ai"]),
        ("groq", &["groq.com"]),
        ("perplexity", &["perplexity.ai"]),
        ("together", &["together.xyz", "together.ai"]),
        ("fireworks", &["fireworks.ai"]),
        ("openrouter", &["openrouter.ai"]),
        ("vercel", &["ai-gateway.vercel.sh"]),
        ("ollama", &["ollama.com"]),
        ("deepseek", &["deepseek.com"]),
        ("moonshot", &["moonshot.cn", "moonshot.ai"]),
        ("zai", &["bigmodel.cn", "z.ai"]),
        ("volcengine", &["volces.com", "volcengine.com"]),
        (
            "minimax",
            &["minimax.cn", "minimax.chat", "minimaxi.com", "minimax.io"],
        ),
        ("vanchin", &["wanqing.streamlakeapi.com"]),
        ("siliconcloud", &["siliconflow.cn", "siliconflow.com"]),
        ("baichuan", &["baichuan-ai.com"]),
        (
            "hunyuan",
            &["hunyuan.cloud.tencent.com", "hunyuan.tencentcloudapi.com"],
        ),
        ("wenxin", &["qianfan.baidubce.com", "aip.baidubce.com"]),
        ("spark", &["xf-yun.com"]),
        ("stepfun", &["stepfun.com"]),
        ("yi", &["lingyiwanwu.com", "01.ai"]),
    ]
    .into_iter()
    .find_map(|(seller, domains)| {
        domains
            .iter()
            .any(|domain| {
                host == *domain
                    || host
                        .strip_suffix(domain)
                        .is_some_and(|prefix| prefix.ends_with('.'))
            })
            .then_some(seller)
    })
}

/// The effective unit rates shown for a group, rounded up in micro-units.
fn scale(price: &mut ModelPrice, ratio: i64) {
    if ratio == ONE {
        return;
    }
    let amount = |rate: i64| {
        let scaled = (i128::from(rate) * i128::from(ratio) + i128::from(ONE - 1)) / i128::from(ONE);
        i64::try_from(scaled).unwrap_or(i64::MAX)
    };
    macro_rules! tokens {
        ($rate:expr) => {{
            let rate = $rate;
            rate.input = amount(rate.input);
            rate.output = amount(rate.output);
            rate.cache_read = rate.cache_read.map(amount);
            rate.cache_write = rate.cache_write.map(amount);
            rate.cache_write_long = rate.cache_write_long.map(amount);
            rate.input_audio = rate.input_audio.map(amount);
            rate.output_audio = rate.output_audio.map(amount);
            rate.cache_read_audio = rate.cache_read_audio.map(amount);
            rate.input_image = rate.input_image.map(amount);
            rate.output_image = rate.output_image.map(amount);
            rate.cache_read_image = rate.cache_read_image.map(amount);
            rate.reasoning = rate.reasoning.map(amount);
        }};
    }
    tokens!(&mut *price);
    price.per_request = price.per_request.map(amount);
    price.web_search = price.web_search.map(amount);
    if let Some(cny) = &mut price.cny_rates {
        scale(cny, ratio);
    }
    if let Some(off_peak) = &mut price.off_peak {
        off_peak.input = amount(off_peak.input);
        off_peak.output = amount(off_peak.output);
        off_peak.cache_read = amount(off_peak.cache_read);
    }
    for tier in price.tiers.iter_mut().flatten() {
        tokens!(tier);
    }
    for tier in price.service_tiers.iter_mut().flatten() {
        tokens!(tier);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn beijing_quotes() -> HashMap<String, SupplierModelQuote> {
        let source: Value = serde_json::from_str(include_str!(
            "../../../../../xtask/data/dashscope-beijing-quotes.json"
        ))
        .unwrap();
        let quotes: Vec<SupplierModelQuote> =
            serde_json::from_value(source["quotes"].clone()).unwrap();
        quotes
            .into_iter()
            .map(|quote| (quote.model.clone(), quote))
            .collect()
    }

    fn price(model: &str, source: &str, setter: &str) -> ModelPrice {
        serde_json::from_value(json!({
            "model": model, "source": source, "price_setter": setter,
            "input": 1_000_000, "output": 3_000_000
        }))
        .unwrap()
    }

    #[test]
    fn upstream_and_group_use_the_same_beijing_quote() {
        let quotes = beijing_quotes();
        let model = "kimi-k2.7-code";
        let beijing = || Route {
            channel: 2,
            seller: Some(BEIJING),
            model,
            sent_as: model,
        };
        let direct = Route {
            channel: 1,
            seller: Some("moonshot"),
            model,
            sent_as: model,
        };
        let wrong_seller = Route {
            channel: 3,
            seller: Some("dashscope"),
            model,
            sent_as: model,
        };
        let prices = [price(model, "builtin", "moonshot")];
        let channel = resolve([beijing()], &prices, &quotes, ONE);
        let group = resolve([direct, beijing(), wrong_seller], &prices, &quotes, 2 * ONE);
        assert_eq!(group.rows.len(), 3);
        assert_eq!(group.rows[0].upstream_ids, [1]);
        assert!(
            matches!(&group.rows[0].rates, ModelPriceRates::Gateway { price } if price.input == 2_000_000)
        );
        assert_eq!(group.rows[1].upstream_ids, [2]);
        assert_eq!(
            serde_json::to_value(&group.rows[1]).unwrap(),
            serde_json::to_value(&channel.rows[0]).unwrap()
        );
        assert_eq!(group.rows[2].upstream_ids, [3]);
        assert!(matches!(
            group.rows[2].rates,
            ModelPriceRates::Missing {
                unmatched: true,
                state: None
            }
        ));
    }

    #[test]
    fn exact_upstream_name_selects_the_quote_and_explicit_prices_take_priority() {
        let quotes = beijing_quotes();
        let model = "team-chat";
        let actual = "kimi/kimi-k2.7-code";
        let routes = || {
            [
                Route {
                    channel: 1,
                    seller: Some(BEIJING),
                    model,
                    sent_as: actual,
                },
                Route {
                    channel: 2,
                    seller: Some(BEIJING),
                    model,
                    sent_as: "KIMI/KIMI-K2.7-CODE",
                },
                Route {
                    channel: 3,
                    seller: Some("dashscope"),
                    model,
                    sent_as: actual,
                },
            ]
        };
        let references = resolve(routes(), &[], &quotes, ONE);
        assert_eq!(references.without_gateway_price, [model]);
        assert_eq!(references.rows[0].upstream_ids, [1]);
        assert!(
            matches!(&references.rows[0].rates, ModelPriceRates::Reference { quote, .. } if quote.model == actual)
        );
        assert_eq!(references.rows[1].upstream_ids, [2, 3]);
        assert!(matches!(
            references.rows[1].rates,
            ModelPriceRates::Missing {
                unmatched: false,
                state: None
            }
        ));
        let configured = resolve(
            routes(),
            &[price(model, "override", "moonshot")],
            &quotes,
            ONE,
        );
        assert_eq!(configured.rows.len(), 1);
        assert_eq!(configured.rows[0].upstream_ids, [1, 2, 3]);
        assert!(matches!(
            configured.rows[0].rates,
            ModelPriceRates::Gateway { .. }
        ));
    }

    #[test]
    fn retired_beijing_models_have_metadata_without_a_rate() {
        let model = "team-chat";
        let sent_as = "qwen1.5-110b-chat";
        let result = resolve(
            [
                Route {
                    channel: 1,
                    seller: Some(BEIJING),
                    model,
                    sent_as,
                },
                Route {
                    channel: 2,
                    seller: Some("dashscope"),
                    model,
                    sent_as,
                },
                Route {
                    channel: 3,
                    seller: Some(BEIJING),
                    model,
                    sent_as: "qwen-max-longcontext",
                },
                Route {
                    channel: 4,
                    seller: Some(BEIJING),
                    model,
                    sent_as: "qwen-deep-search-planning",
                },
            ],
            &[],
            &beijing_quotes(),
            ONE,
        );
        let retired = result
            .rows
            .iter()
            .find(|row| row.upstream_ids == [1])
            .unwrap();
        assert_eq!(retired.release_date.as_deref(), Some("2024-04-25"));
        assert_eq!(retired.context_tokens, Some(32_768));
        assert!(matches!(
            retired.rates,
            ModelPriceRates::Missing {
                state: Some(SupplierModelState::Retired),
                ..
            }
        ));
        assert!(result.rows.iter().any(|row| row.upstream_ids == [3]
            && matches!(
                row.rates,
                ModelPriceRates::Missing {
                    state: Some(SupplierModelState::ClosedToNewCalls),
                    ..
                }
            )));
        assert!(result.rows.iter().any(|row| row.upstream_ids == [2, 4]
            && matches!(row.rates, ModelPriceRates::Missing { state: None, .. })));
    }

    #[test]
    fn channel_seller_checks_the_endpoint_domain_and_region() {
        assert_eq!(
            seller("https://workspace.cn-beijing.maas.aliyuncs.com/v1"),
            Some(BEIJING)
        );
        assert_eq!(seller("https://dashscope.aliyuncs.com/v1"), Some(BEIJING));
        assert_eq!(
            seller("https://dashscope-intl.aliyuncs.com/v1"),
            Some("dashscope")
        );
        assert_eq!(
            seller("https://workspace.ap-southeast-1.maas.aliyuncs.com/v1"),
            Some("dashscope")
        );
        assert_eq!(seller("https://dashscope.aliyuncs.com@proxy.example"), None);
        assert_eq!(seller("https://api.moonshot.cn.proxy.example"), None);
        let price = price("kimi-k2.7-code", "builtin", "moonshot");
        assert!(!applies(
            &price,
            &Route {
                channel: 1,
                seller: Some("moonshot"),
                model: &price.model,
                sent_as: "kimi-k3",
            }
        ));
        assert!(!applies(
            &price,
            &Route {
                channel: 1,
                seller: None,
                model: &price.model,
                sent_as: &price.model,
            }
        ));
    }

    #[test]
    fn group_multiplier_scales_both_currencies_and_preserves_price_fallbacks() {
        let mut price: ModelPrice = serde_json::from_value(json!({
            "model": "m", "input": 1_000_001, "output": 3_000_000,
            "cache_read": 100_000, "cache_write": null, "web_search": 25_000,
            "per_request": 10,
            "cny_rates": {
                "model": "m", "input": 5_000_000, "output": 22_000_000,
                "tiers": [{ "above_tokens": 32_000, "input": 7_000_000, "output": 26_000_000 }]
            }
        }))
        .unwrap();
        let base = serde_json::to_value(&price).unwrap();
        scale(&mut price, ONE);
        assert_eq!(serde_json::to_value(&price).unwrap(), base);
        scale(&mut price, 1_500_000);
        assert_eq!((price.input, price.output), (1_500_002, 4_500_000));
        assert_eq!((price.cache_read, price.cache_write), (Some(150_000), None));
        assert_eq!(
            (price.web_search, price.per_request),
            (Some(37_500), Some(15))
        );
        let cny = price.cny_rates.unwrap();
        assert_eq!((cny.input, cny.output), (7_500_000, 33_000_000));
        let tier = &cny.tiers.unwrap()[0];
        assert_eq!(
            (tier.above_tokens, tier.input, tier.output),
            (32_000, 10_500_000, 39_000_000)
        );
    }
}
