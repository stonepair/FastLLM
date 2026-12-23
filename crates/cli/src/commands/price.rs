//! `fastllm price ...`: model prices.

use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use clap::{Args, Subcommand};
use fastllm_store::Store;

use crate::commands::audit::audit;
use crate::secret::secret_key;
use crate::util::{parse_usd, usd};

#[derive(Subcommand)]
pub(crate) enum PriceCommand {
    /// Create or edit one row of a model's prices. Token prices are USD per
    /// million tokens. Only the flags given change; `none` clears an
    /// optional price back to its fallback.
    ///
    /// The row is picked by `--tier` and `--above`: the standard prices by
    /// default, a service tier's with `--tier`, a long-context tier's with
    /// `--above` (of the standard prices, or of `--tier`'s). A new row
    /// needs `--input` and `--output`; its other prices start as those of
    /// the row it extends, as `price import` fills them.
    ///
    /// Examples:
    ///   price set gpt-x --input 2.5 --output 15
    ///   price set gpt-x --above 272k --input 5 --output 22.5
    ///   price set gpt-x --tier priority --input 5 --output 30
    ///   price set gpt-x --tier priority --cache-read none
    ///   price set claude-x --fast-ratio 2 --web-search 0.01
    #[command(verbatim_doc_comment)]
    Set {
        model: String,
        /// `flex`, `priority` or `ultrafast`; `standard` is the default.
        #[arg(long, value_parser = parse_tier)]
        tier: Option<fastllm_store::ServiceTier>,
        /// A long-context tier: requests with more input tokens than this,
        /// e.g. `200k` or `272000`.
        #[arg(long, value_parser = parse_tokens)]
        above: Option<i64>,
        #[command(flatten)]
        row: RowPrices,
        /// Flat price per request, in USD. Whole model only.
        #[arg(long, value_parser = parse_usd)]
        per_request: Option<i64>,
        /// Price of one web search, in USD; `none`: requests that turn web
        /// search on are refused. Whole model only.
        #[arg(long, value_parser = parse_price_or_none)]
        web_search: Option<Clearable>,
        /// Charge web search once per request however many searches it
        /// ran (Gemini 2.x). Whole model only.
        #[arg(long)]
        web_search_per_request: Option<bool>,
        /// Anthropic fast mode: every token price times this, e.g. `2`;
        /// `none`: fast requests are refused. Whole model only.
        #[arg(long, value_parser = parse_price_or_none)]
        fast_ratio: Option<Clearable>,
    },
    /// Remove a service tier (with its long-context tiers) or a
    /// long-context tier. Requests at a removed service tier are refused.
    Remove {
        model: String,
        #[arg(long, value_parser = parse_tier)]
        tier: Option<fastllm_store::ServiceTier>,
        #[arg(long, value_parser = parse_tokens)]
        above: Option<i64>,
    },
    /// Show one model's prices.
    Show { model: String },
    /// List prices, optionally only models starting with PREFIX.
    List { prefix: Option<String> },
    /// Delete a model's price; billed requests for it are then refused.
    Delete { model: String },
    /// Import chat models from litellm's model_prices_and_context_window.json.
    /// Existing prices for the same models are replaced.
    Import {
        file: PathBuf,
        /// Only import models whose name starts with this, e.g. `gpt-`.
        #[arg(long)]
        prefix: Option<String>,
    },
}

/// The token prices of one row, as flags. Absent flags leave the price
/// as it is.
#[derive(Args, Clone, Default)]
pub(crate) struct RowPrices {
    #[arg(long, value_parser = parse_price)]
    input: Option<i64>,
    #[arg(long, value_parser = parse_price)]
    output: Option<i64>,
    /// `none`: the row's input price.
    #[arg(long, value_parser = parse_price_or_none)]
    cache_read: Option<Clearable>,
    /// `none`: the row's input price.
    #[arg(long, value_parser = parse_price_or_none)]
    cache_write: Option<Clearable>,
    /// Cache writes with long retention (Anthropic 1 hour, OpenAI 12
    /// hours). `none`: the row's cache write price.
    #[arg(long, value_parser = parse_price_or_none)]
    cache_write_long: Option<Clearable>,
    /// Audio input tokens. `none`: the row's input price.
    #[arg(long, value_parser = parse_price_or_none)]
    audio_in: Option<Clearable>,
    /// Audio output tokens. `none`: the row's output price.
    #[arg(long, value_parser = parse_price_or_none)]
    audio_out: Option<Clearable>,
    /// Cached audio input tokens. `none`: the row's cache read price.
    #[arg(long, value_parser = parse_price_or_none)]
    cached_audio: Option<Clearable>,
    /// Reasoning tokens. `none`: the row's output price.
    #[arg(long, value_parser = parse_price_or_none)]
    reasoning: Option<Clearable>,
}

impl RowPrices {
    fn is_empty(&self) -> bool {
        self.input.is_none()
            && self.output.is_none()
            && self.cache_read.is_none()
            && self.cache_write.is_none()
            && self.cache_write_long.is_none()
            && self.audio_in.is_none()
            && self.audio_out.is_none()
            && self.cached_audio.is_none()
            && self.reasoning.is_none()
    }
}

/// A value for an optional price: set it, or clear it (`none`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Clearable {
    Set(i64),
    Clear,
}

impl Clearable {
    fn value(self) -> Option<i64> {
        match self {
            Self::Set(v) => Some(v),
            Self::Clear => None,
        }
    }
}

/// A non-negative USD amount.
fn parse_price(s: &str) -> Result<i64, String> {
    let v = parse_usd(s)?;
    if v < 0 {
        return Err(format!("`{s}`: a price cannot be negative"));
    }
    Ok(v)
}

fn parse_price_or_none(s: &str) -> Result<Clearable, String> {
    if s.trim().eq_ignore_ascii_case("none") {
        return Ok(Clearable::Clear);
    }
    parse_price(s).map(Clearable::Set)
}

fn parse_tier(s: &str) -> Result<fastllm_store::ServiceTier, String> {
    fastllm_store::ServiceTier::from_name(s.trim()).ok_or_else(|| {
        format!("`{s}` is not a service tier: standard, flex, priority or ultrafast")
    })
}

/// A token count like `200k`, `1m` or `272000`.
fn parse_tokens(s: &str) -> Result<i64, String> {
    let t = s.trim().to_ascii_lowercase();
    let (digits, scale) = if let Some(d) = t.strip_suffix('k') {
        (d, 1_000)
    } else if let Some(d) = t.strip_suffix('m') {
        (d, 1_000_000)
    } else {
        (t.as_str(), 1)
    };
    digits
        .parse::<i64>()
        .ok()
        .and_then(|n| n.checked_mul(scale))
        .filter(|n| *n > 0)
        .ok_or_else(|| format!("`{s}` is not a token count, like 200k or 272000"))
}

/// The optional prices a new row starts with: those of the row it
/// extends.
#[derive(Clone, Copy)]
struct Inherited {
    cache_read: Option<i64>,
    cache_write: Option<i64>,
    cache_write_long: Option<i64>,
    extras: fastllm_core::pricing::Extras,
}

/// Applies `edit` to one row's fields.
macro_rules! edit_row {
    ($row:expr, $edit:expr) => {{
        let (r, e) = ($row, $edit);
        if let Some(v) = e.input {
            r.input = v;
        }
        if let Some(v) = e.output {
            r.output = v;
        }
        let set = |slot: &mut Option<i64>, v: Option<Clearable>| {
            if let Some(v) = v {
                *slot = v.value();
            }
        };
        set(&mut r.cache_read, e.cache_read);
        set(&mut r.cache_write, e.cache_write);
        set(&mut r.cache_write_long, e.cache_write_long);
        set(&mut r.extras.input_audio, e.audio_in);
        set(&mut r.extras.output_audio, e.audio_out);
        set(&mut r.extras.cache_read_audio, e.cached_audio);
        set(&mut r.extras.reasoning, e.reasoning);
        Inherited {
            cache_read: r.cache_read,
            cache_write: r.cache_write,
            cache_write_long: r.cache_write_long,
            extras: r.extras,
        }
    }};
}

/// What `price set` changes beyond the row's token prices.
#[derive(Clone, Copy, Default)]
struct ModelEdit {
    per_request: Option<i64>,
    web_search: Option<Clearable>,
    web_search_per_request: Option<bool>,
    fast_ratio: Option<Clearable>,
}

impl ModelEdit {
    fn is_empty(&self) -> bool {
        self.per_request.is_none()
            && self.web_search.is_none()
            && self.web_search_per_request.is_none()
            && self.fast_ratio.is_none()
    }
}

/// `price set`: `before` (the model's current price, if any) with one row
/// edited. Pure, so it can be tested without a database.
fn edit_price(
    model: &str,
    before: Option<fastllm_core::pricing::Price>,
    tier: Option<fastllm_store::ServiceTier>,
    above: Option<i64>,
    row: &RowPrices,
    whole: ModelEdit,
) -> Result<fastllm_core::pricing::Price, String> {
    use fastllm_core::pricing::{PriceTier, ServiceTierPrice};
    use fastllm_protocol::relay::ServiceTier;
    let tier = tier.unwrap_or(ServiceTier::Standard);
    if row.is_empty() && whole.is_empty() {
        return Err("nothing to change; give a price flag".into());
    }
    if !whole.is_empty() && (tier != ServiceTier::Standard || above.is_some()) {
        return Err(
            "--per-request, --web-search, --web-search-per-request and --fast-ratio apply \
             to the whole model; leave out --tier and --above"
                .into(),
        );
    }
    let new_row = |what: &str| -> Result<(i64, i64), String> {
        match (row.input, row.output) {
            (Some(i), Some(o)) => Ok((i, o)),
            _ => Err(format!("{what} is new: give both --input and --output")),
        }
    };
    let mut p = match before {
        Some(p) => p,
        None => {
            if tier != ServiceTier::Standard || above.is_some() {
                return Err(format!(
                    "`{model}` has no price yet: set its standard price first"
                ));
            }
            let (input, output) = new_row(&format!("`{model}`"))?;
            fastllm_core::pricing::Price {
                model: model.to_owned(),
                input,
                output,
                cache_read: None,
                cache_write: None,
                cache_write_long: None,
                per_request: 0,
                tiers: Vec::new(),
                service_tiers: Vec::new(),
                fast_ratio: None,
                extras: fastllm_core::pricing::Extras::default(),
                web_search: None,
                web_search_per_request: false,
                off_peak: None,
            }
        }
    };
    let standard = Inherited {
        cache_read: p.cache_read,
        cache_write: p.cache_write,
        cache_write_long: p.cache_write_long,
        extras: p.extras,
    };
    // A long-context tier in `tiers` at `above`, created from `parent`
    // when missing.
    let long = |tiers: &mut Vec<PriceTier>,
                above: i64,
                parent: Inherited,
                label: &str|
     -> Result<usize, String> {
        if let Some(i) = tiers.iter().position(|t| t.above_tokens == above) {
            return Ok(i);
        }
        let (input, output) = new_row(&format!("{label} above {above} tokens"))?;
        tiers.push(PriceTier {
            above_tokens: above,
            input,
            output,
            cache_read: parent.cache_read,
            cache_write: parent.cache_write,
            cache_write_long: parent.cache_write_long,
            extras: parent.extras,
        });
        tiers.sort_by_key(|t| t.above_tokens);
        Ok(tiers
            .iter()
            .position(|t| t.above_tokens == above)
            .unwrap_or(0))
    };
    match (tier, above) {
        (ServiceTier::Standard, None) => {
            edit_row!(&mut p, row);
        }
        (ServiceTier::Standard, Some(n)) => {
            let i = long(&mut p.tiers, n, standard, "the standard tier")?;
            edit_row!(&mut p.tiers[i], row);
        }
        (t, above) => {
            let name = t.as_str();
            let s = match p.service_tiers.iter().position(|s| s.tier == t) {
                Some(i) => i,
                None if above.is_some() => {
                    return Err(format!(
                        "set `{model}`'s {name} prices first (without --above)"
                    ));
                }
                None => {
                    let (input, output) = new_row(&format!("the {name} tier"))?;
                    p.service_tiers.push(ServiceTierPrice {
                        tier: t,
                        input,
                        output,
                        cache_read: standard.cache_read,
                        cache_write: standard.cache_write,
                        cache_write_long: standard.cache_write_long,
                        extras: standard.extras,
                        tiers: Vec::new(),
                    });
                    p.service_tiers.sort_by_key(|s| s.tier);
                    p.service_tiers
                        .iter()
                        .position(|s| s.tier == t)
                        .unwrap_or(0)
                }
            };
            let st = &mut p.service_tiers[s];
            match above {
                None => {
                    edit_row!(st, row);
                }
                Some(n) => {
                    let parent = Inherited {
                        cache_read: st.cache_read,
                        cache_write: st.cache_write,
                        cache_write_long: st.cache_write_long,
                        extras: st.extras,
                    };
                    let i = long(&mut st.tiers, n, parent, &format!("the {name} tier"))?;
                    edit_row!(&mut st.tiers[i], row);
                }
            }
        }
    }
    if let Some(v) = whole.per_request {
        p.per_request = v;
    }
    if let Some(v) = whole.web_search {
        p.web_search = v.value();
    }
    if let Some(v) = whole.web_search_per_request {
        p.web_search_per_request = v;
    }
    if let Some(v) = whole.fast_ratio {
        if v == Clearable::Set(0) {
            return Err("--fast-ratio must be above 0".into());
        }
        p.fast_ratio = v.value();
    }
    Ok(p)
}

/// `price remove`: `p` without one service tier or long-context tier.
fn remove_price_row(
    mut p: fastllm_core::pricing::Price,
    tier: Option<fastllm_store::ServiceTier>,
    above: Option<i64>,
) -> Result<fastllm_core::pricing::Price, String> {
    use fastllm_store::ServiceTier;
    let model = p.model.clone();
    match (tier.unwrap_or(ServiceTier::Standard), above) {
        (ServiceTier::Standard, None) => {
            return Err(format!(
                "give --tier or --above; to remove `{model}` entirely use `price delete`"
            ));
        }
        (ServiceTier::Standard, Some(n)) => {
            let before = p.tiers.len();
            p.tiers.retain(|t| t.above_tokens != n);
            if p.tiers.len() == before {
                return Err(format!("`{model}` has no tier above {n} tokens"));
            }
        }
        (t, None) => {
            let before = p.service_tiers.len();
            p.service_tiers.retain(|s| s.tier != t);
            if p.service_tiers.len() == before {
                return Err(format!("`{model}` has no {} prices", t.as_str()));
            }
        }
        (t, Some(n)) => {
            let s = p
                .service_tiers
                .iter_mut()
                .find(|s| s.tier == t)
                .ok_or_else(|| format!("`{model}` has no {} prices", t.as_str()))?;
            let before = s.tiers.len();
            s.tiers.retain(|x| x.above_tokens != n);
            if s.tiers.len() == before {
                return Err(format!(
                    "`{model}`'s {} prices have no tier above {n} tokens",
                    t.as_str()
                ));
            }
        }
    }
    Ok(p)
}

/// A price as recorded in the audit log: every field.
fn price_snapshot(p: &fastllm_core::pricing::Price) -> serde_json::Value {
    let extras = |e: fastllm_core::pricing::Extras| {
        serde_json::json!({"input_audio": e.input_audio, "output_audio": e.output_audio,
                           "cache_read_audio": e.cache_read_audio, "reasoning": e.reasoning})
    };
    let tiers = |ts: &[fastllm_core::pricing::PriceTier]| {
        ts.iter()
            .map(|t| {
                serde_json::json!({"above_tokens": t.above_tokens, "input": t.input,
                    "output": t.output, "cache_read": t.cache_read,
                    "cache_write": t.cache_write, "cache_write_long": t.cache_write_long,
                    "extras": extras(t.extras)})
            })
            .collect::<Vec<_>>()
    };
    serde_json::json!({
        "model": p.model, "input": p.input, "output": p.output,
        "cache_read": p.cache_read, "cache_write": p.cache_write,
        "cache_write_long": p.cache_write_long, "extras": extras(p.extras),
        "per_request": p.per_request, "web_search": p.web_search,
        "web_search_per_request": p.web_search_per_request, "fast_ratio": p.fast_ratio,
        "tiers": tiers(&p.tiers),
        "service_tiers": p.service_tiers.iter().map(|s| serde_json::json!({
            "tier": s.tier.as_str(), "input": s.input, "output": s.output,
            "cache_read": s.cache_read, "cache_write": s.cache_write,
            "cache_write_long": s.cache_write_long, "extras": extras(s.extras),
            "tiers": tiers(&s.tiers)})).collect::<Vec<_>>(),
    })
}

/// A token count as `price set --above` takes it: `272k`, `1m`, `1500`.
fn tokens_label(n: i64) -> String {
    if n % 1_000_000 == 0 {
        format!("{}m", n / 1_000_000)
    } else if n % 1000 == 0 {
        format!("{}k", n / 1000)
    } else {
        n.to_string()
    }
}

/// One row of token prices on one line, after `label`.
fn price_row_line(
    label: &str,
    input: i64,
    output: i64,
    cache: [Option<i64>; 3],
    e: fastllm_core::pricing::Extras,
) -> String {
    let [cache_read, cache_write, cache_write_long] = cache;
    let mut out = format!("{label}in ${}/M  out ${}/M", usd(input), usd(output));
    for (name, v) in [
        ("cache read", cache_read),
        ("cache write", cache_write),
        ("long cache write", cache_write_long),
        ("audio in", e.input_audio),
        ("audio out", e.output_audio),
        ("cached audio", e.cache_read_audio),
        ("reasoning", e.reasoning),
    ] {
        if let Some(v) = v {
            out.push_str(&format!("  {name} ${}/M", usd(v)));
        }
    }
    out
}

/// A model's prices for `price show` and `price list`: the standard row,
/// then its long-context tiers, then each service tier with its own.
fn price_lines(p: &fastllm_core::pricing::Price) -> Vec<String> {
    let mut out = vec![price_row_line(
        &format!("{}  ", p.model),
        p.input,
        p.output,
        [p.cache_read, p.cache_write, p.cache_write_long],
        p.extras,
    )];
    let tier_lines =
        |out: &mut Vec<String>, prefix: &str, tiers: &[fastllm_core::pricing::PriceTier]| {
            for t in tiers {
                out.push(price_row_line(
                    &format!("    {prefix}above {}: ", tokens_label(t.above_tokens)),
                    t.input,
                    t.output,
                    [t.cache_read, t.cache_write, t.cache_write_long],
                    t.extras,
                ));
            }
        };
    tier_lines(&mut out, "", &p.tiers);
    for s in &p.service_tiers {
        let name = s.tier.as_str();
        out.push(price_row_line(
            &format!("    {name}: "),
            s.input,
            s.output,
            [s.cache_read, s.cache_write, s.cache_write_long],
            s.extras,
        ));
        tier_lines(&mut out, &format!("{name} "), &s.tiers);
    }
    let mut whole = Vec::new();
    if p.per_request > 0 {
        whole.push(format!("${} per request", usd(p.per_request)));
    }
    if let Some(w) = p.web_search {
        whole.push(format!(
            "web search ${} per {}",
            usd(w),
            if p.web_search_per_request {
                "grounded request"
            } else {
                "search"
            }
        ));
    }
    if let Some(r) = p.fast_ratio {
        whole.push(format!("fast mode x{}", usd(r)));
    }
    if !whole.is_empty() {
        out.push(format!("    {}", whole.join("  ")));
    }
    out
}

#[allow(clippy::print_stdout)]
pub(crate) async fn price(database: PathBuf, cmd: PriceCommand) -> Result<()> {
    let store = Store::open(&database, secret_key(&database)?)
        .await
        .with_context(|| format!("opening {}", database.display()))?;
    let b = store.billing();
    const APPLY: &str = "send SIGHUP to a running gateway to apply";
    let find = |model: String| {
        let b = b.clone();
        async move { Ok::<_, anyhow::Error>(b.prices().await?.into_iter().find(|x| x.model == model)) }
    };
    match cmd {
        PriceCommand::Set {
            model,
            tier,
            above,
            row,
            per_request,
            web_search,
            web_search_per_request,
            fast_ratio,
        } => {
            let model = model.trim().to_owned();
            let before = find(model.clone()).await?;
            let whole = ModelEdit {
                per_request,
                web_search,
                web_search_per_request,
                fast_ratio,
            };
            let p = edit_price(&model, before.clone(), tier, above, &row, whole)
                .map_err(anyhow::Error::msg)?;
            b.set_price(&p).await?;
            audit(
                &store,
                "price.set",
                "price",
                None,
                before.as_ref().map(price_snapshot),
                Some(price_snapshot(&p)),
            )
            .await;
            for line in price_lines(&p) {
                println!("{line}");
            }
            println!("{APPLY}");
        }
        PriceCommand::Remove { model, tier, above } => {
            let Some(before) = find(model.clone()).await? else {
                bail!("`{model}` has no price");
            };
            let p = remove_price_row(before.clone(), tier, above).map_err(anyhow::Error::msg)?;
            b.set_price(&p).await?;
            audit(
                &store,
                "price.set",
                "price",
                None,
                Some(price_snapshot(&before)),
                Some(price_snapshot(&p)),
            )
            .await;
            for line in price_lines(&p) {
                println!("{line}");
            }
            println!("{APPLY}");
        }
        PriceCommand::Show { model } => {
            let Some(p) = find(model.clone()).await? else {
                bail!("`{model}` has no price");
            };
            for line in price_lines(&p) {
                println!("{line}");
            }
        }
        PriceCommand::List { prefix } => {
            let prices: Vec<_> = b
                .prices()
                .await?
                .into_iter()
                .filter(|p| prefix.as_deref().is_none_or(|x| p.model.starts_with(x)))
                .collect();
            if prices.is_empty() {
                println!("no prices; billed requests are refused until one is set");
            }
            for p in &prices {
                for line in price_lines(p) {
                    println!("{line}");
                }
            }
        }
        PriceCommand::Delete { model } => {
            let before = find(model.clone()).await?;
            b.delete_price(&model).await?;
            audit(
                &store,
                "price.delete",
                "price",
                None,
                before.as_ref().map(price_snapshot),
                None,
            )
            .await;
            println!("deleted price for `{model}`; {APPLY}");
        }
        PriceCommand::Import { file, prefix } => {
            let text = std::fs::read_to_string(&file)
                .with_context(|| format!("reading {}", file.display()))?;
            let prices = fastllm_core::catalog::parse(&text, prefix.as_deref())?;
            let n = b.set_prices(&prices).await?;
            audit(
                &store,
                "price.import",
                "price",
                None,
                None,
                Some(serde_json::json!({"file": file.display().to_string(), "models": n})),
            )
            .await;
            println!("imported {n} prices from {}; {APPLY}", file.display());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn base_price() -> fastllm_core::pricing::Price {
        edit_price(
            "m",
            None,
            None,
            None,
            &RowPrices {
                input: Some(2_000_000),
                output: Some(10_000_000),
                cache_read: Some(Clearable::Set(200_000)),
                ..RowPrices::default()
            },
            ModelEdit::default(),
        )
        .unwrap()
    }

    fn io(input: i64, output: i64) -> RowPrices {
        RowPrices {
            input: Some(input),
            output: Some(output),
            ..RowPrices::default()
        }
    }

    #[test]
    fn tokens_parse_and_print() {
        for (s, n) in [
            ("200k", 200_000),
            ("272K", 272_000),
            ("1m", 1_000_000),
            ("1500", 1500),
        ] {
            assert_eq!(parse_tokens(s), Ok(n));
        }
        assert!(parse_tokens("0").is_err() && parse_tokens("lots").is_err());
        assert_eq!(tokens_label(272_000), "272k");
        assert_eq!(tokens_label(1_000_000), "1m");
        assert_eq!(tokens_label(1500), "1500");
    }

    #[test]
    fn price_set_edits_one_row_and_keeps_the_rest() {
        use fastllm_store::ServiceTier::{Flex, Priority};
        let p = base_price();
        let none = ModelEdit::default();
        // A new long-context tier starts from the standard cache price.
        let p = edit_price(
            "m",
            Some(p),
            None,
            Some(272_000),
            &io(4_000_000, 15_000_000),
            none,
        )
        .unwrap();
        assert_eq!(p.tiers[0].cache_read, Some(200_000));
        // A new service tier, then one of its long-context tiers.
        let p = edit_price(
            "m",
            Some(p),
            Some(Priority),
            None,
            &io(4_000_000, 20_000_000),
            none,
        )
        .unwrap();
        let p = edit_price(
            "m",
            Some(p),
            Some(Priority),
            Some(272_000),
            &io(8_000_000, 30_000_000),
            none,
        )
        .unwrap();
        assert_eq!(p.service_tiers[0].tiers[0].input, 8_000_000);
        // Changing one price leaves every other alone.
        let only_output = RowPrices {
            output: Some(11_000_000),
            ..RowPrices::default()
        };
        let q = edit_price("m", Some(p.clone()), None, None, &only_output, none).unwrap();
        assert_eq!((q.input, q.output), (2_000_000, 11_000_000));
        assert_eq!(
            (q.tiers.clone(), q.service_tiers.clone()),
            (p.tiers.clone(), p.service_tiers.clone())
        );
        // `none` clears an optional price.
        let clear = RowPrices {
            cache_read: Some(Clearable::Clear),
            ..RowPrices::default()
        };
        let q = edit_price("m", Some(p.clone()), Some(Priority), None, &clear, none).unwrap();
        assert_eq!(q.service_tiers[0].cache_read, None);
        assert_eq!(q.cache_read, Some(200_000), "only the priority row");

        // Refusals.
        let err = |r: Result<fastllm_core::pricing::Price, String>| r.unwrap_err();
        assert!(
            err(edit_price("n", None, Some(Flex), None, &io(1, 1), none))
                .contains("standard price first")
        );
        assert!(
            err(edit_price(
                "m",
                Some(p.clone()),
                Some(Flex),
                None,
                &only_output,
                none
            ))
            .contains("both --input and --output")
        );
        assert!(
            err(edit_price(
                "m",
                Some(p.clone()),
                Some(Flex),
                Some(5),
                &io(1, 1),
                none
            ))
            .contains("without --above")
        );
        let search = ModelEdit {
            web_search: Some(Clearable::Set(10_000)),
            ..ModelEdit::default()
        };
        assert!(
            err(edit_price(
                "m",
                Some(p.clone()),
                Some(Priority),
                None,
                &RowPrices::default(),
                search
            ))
            .contains("whole model")
        );
        assert!(
            err(edit_price(
                "m",
                Some(p.clone()),
                None,
                None,
                &RowPrices::default(),
                none
            ))
            .contains("nothing to change")
        );
        let q = edit_price(
            "m",
            Some(p.clone()),
            None,
            None,
            &RowPrices::default(),
            search,
        )
        .unwrap();
        assert_eq!(q.web_search, Some(10_000));
    }

    #[test]
    fn price_remove_drops_one_row() {
        use fastllm_store::ServiceTier::{Flex, Priority};
        let none = ModelEdit::default();
        let p = edit_price(
            "m",
            Some(base_price()),
            None,
            Some(200_000),
            &io(1, 1),
            none,
        )
        .unwrap();
        let p = edit_price("m", Some(p), Some(Priority), None, &io(1, 1), none).unwrap();
        let p = edit_price("m", Some(p), Some(Priority), Some(200_000), &io(2, 2), none).unwrap();

        let q = remove_price_row(p.clone(), Some(Priority), Some(200_000)).unwrap();
        assert!(q.service_tiers[0].tiers.is_empty());
        assert_eq!(q.tiers.len(), 1, "the standard tier stays");
        let q = remove_price_row(p.clone(), Some(Priority), None).unwrap();
        assert!(q.service_tiers.is_empty());
        let q = remove_price_row(p.clone(), None, Some(200_000)).unwrap();
        assert!(q.tiers.is_empty());
        assert_eq!(q.service_tiers[0].tiers.len(), 1, "priority's stays");
        assert!(remove_price_row(p.clone(), None, None).is_err());
        assert!(remove_price_row(p.clone(), Some(Flex), None).is_err());
        assert!(remove_price_row(p, None, Some(1)).is_err());
    }
}
