//! Repository maintenance tasks. Run with `cargo xtask <task>`.

mod extract_examples;
mod gen_ts;
mod mappings;
mod prices;
mod rust_types;
mod spec_check;

use anyhow::{Result, bail};

const USAGE: &str = "\
usage: cargo xtask <task>

tasks:
  check-specs   compare fastllm-protocol wire types with the official API
                specs in reference/official/ (fetch them with
                scripts/fetch-official-specs.sh)
  extract-examples
                regenerate test fixtures from the official examples
                embedded in the specs
  gen-ts [--check]
                write the admin API's TypeScript types to
                web/src/api/types.ts; --check fails if it is stale
  update-prices <litellm json> [YYYY-MM-DD] [--models-dev <models.dev api.json>]
                [--compare <previous catalog.json>] [--publish-v2 <output.json>]
                [--source-quotes <price-sources.json>]
                --publish <output.json>
                generate the public price feed from litellm's
                model_prices_and_context_window.json, with metadata and
                price cross-checks from models.dev's api.json
  prepare-price-assets <litellm.json> <models-dev.json> <source-quotes.json> <output-dir>
                [<openrouter-models.json> <vercel-models.json>]
                produce validated website price assets from local snapshots
  prepare-managed-price-assets <published price-catalog.json> <output-dir> [<reviewed-prices.json>]
                apply reviewed official quotes to a website price publication
  prepare-dashscope-price-assets <published price-catalog.json> <output-dir>
                update the Beijing DashScope supplier quotes
  collect-cny-rate <output.json>
                fetch the official CFETS USD/CNY reference rate
  collect-supplier-prices <price-sources.json> [supplier ...]
                fetch public prices for all configured suppliers, or those named";

fn main() -> Result<()> {
    let task = std::env::args().nth(1);
    match task.as_deref() {
        Some("check-specs") => spec_check::run(&spec_check::workspace_root(), mappings::SUITES),
        Some("extract-examples") => extract_examples::run(&spec_check::workspace_root()),
        Some("gen-ts") => {
            let check = std::env::args().nth(2).as_deref() == Some("--check");
            gen_ts::run(&spec_check::workspace_root(), check)
        }
        Some("collect-cny-rate") => {
            let args: Vec<_> = std::env::args_os().skip(2).collect();
            let [path] = args.as_slice() else {
                bail!("usage: cargo xtask collect-cny-rate <output.json>");
            };
            prices::collect_cny_rate(path.as_ref())
        }
        Some("collect-supplier-prices") => {
            let args: Vec<_> = std::env::args_os().skip(2).collect();
            let [path, suppliers @ ..] = args.as_slice() else {
                bail!(
                    "usage: cargo xtask collect-supplier-prices <price-sources.json> [supplier ...]"
                );
            };
            prices::collect::run(path.as_ref(), suppliers)
        }
        Some("prepare-dashscope-price-assets") => {
            let args: Vec<_> = std::env::args_os().skip(2).collect();
            let [base, out] = args.as_slice() else {
                bail!(
                    "usage: cargo xtask prepare-dashscope-price-assets <published price-catalog.json> <output-dir>"
                );
            };
            prices::prepare_dashscope_assets(base.as_ref(), out.as_ref())
        }
        Some("prepare-managed-price-assets") => {
            let args: Vec<_> = std::env::args_os().skip(2).collect();
            match args.as_slice() {
                [base, out] => {
                    prices::prepare_managed_assets(base.as_ref(), out.as_ref(), None, None)
                }
                [base, out, prices] => prices::prepare_managed_assets(
                    base.as_ref(),
                    out.as_ref(),
                    Some(prices.as_ref()),
                    None,
                ),
                _ => bail!(
                    "usage: cargo xtask prepare-managed-price-assets <published price-catalog.json> <output-dir> [<reviewed-prices.json>]"
                ),
            }
        }
        Some(command @ ("prepare-kimi-price-assets" | "prepare-deepseek-price-assets")) => {
            let args: Vec<_> = std::env::args_os().skip(2).collect();
            let [base, out] = args.as_slice() else {
                bail!("usage: cargo xtask {command} <published price-catalog.json> <output-dir>");
            };
            let provider = if command == "prepare-kimi-price-assets" {
                "moonshot"
            } else {
                "deepseek"
            };
            prices::prepare_managed_assets(base.as_ref(), out.as_ref(), None, Some(provider))
        }
        Some("prepare-price-assets") => {
            let args: Vec<_> = std::env::args_os().skip(2).collect();
            match args.as_slice() {
                [litellm, models_dev, source_quotes, out, metadata @ ..]
                    if metadata.is_empty() || metadata.len() == 2 =>
                {
                    prices::prepare_assets(
                        litellm.as_ref(),
                        models_dev.as_ref(),
                        source_quotes.as_ref(),
                        out.as_ref(),
                        metadata,
                    )
                }
                _ => bail!(
                    "usage: cargo xtask prepare-price-assets <litellm.json> <models-dev.json> \
                     <source-quotes.json> <output-dir> [<openrouter-models.json> <vercel-models.json>]"
                ),
            }
        }
        Some("update-prices") => {
            let args: Vec<String> = std::env::args().skip(2).collect();
            let mut file = None;
            let mut date = None;
            let mut models_dev = None;
            let mut publish = None;
            let mut legacy = None;
            let mut previous = None;
            let mut source_quotes = None;
            let mut it = args.iter();
            while let Some(a) = it.next() {
                match a.as_str() {
                    "--models-dev" | "--release-dates" => {
                        models_dev = Some(
                            it.next()
                                .ok_or_else(|| anyhow::anyhow!("missing {a} file"))?
                                .clone(),
                        );
                    }
                    "--publish" => {
                        publish = Some(
                            it.next()
                                .ok_or_else(|| anyhow::anyhow!("missing --publish output path"))?
                                .clone(),
                        );
                    }
                    "--compare" => {
                        previous = Some(
                            it.next()
                                .ok_or_else(|| anyhow::anyhow!("missing previous catalog path"))?
                                .clone(),
                        );
                    }
                    "--source-quotes" => {
                        source_quotes = Some(
                            it.next()
                                .ok_or_else(|| anyhow::anyhow!("missing --source-quotes path"))?
                                .clone(),
                        );
                    }
                    "--publish-v2" => {
                        legacy = Some(
                            it.next()
                                .ok_or_else(|| anyhow::anyhow!("missing --publish-v2 output path"))?
                                .clone(),
                        );
                    }
                    _ if a.starts_with('-') => bail!("unknown option `{a}`"),
                    _ if file.is_none() => file = Some(a.clone()),
                    _ if date.is_none() => date = Some(a.clone()),
                    _ => bail!("unexpected argument `{a}`"),
                }
            }
            let (Some(file), Some(publish)) = (file, publish) else {
                bail!(
                    "usage: cargo xtask update-prices <litellm json> [YYYY-MM-DD] \
                     [--models-dev <api.json>] [--compare <catalog.json>] \
                     [--source-quotes <price-sources.json>] [--publish-v2 <output.json>] --publish <output.json>"
                );
            };
            prices::run(
                std::path::Path::new(&file),
                date.as_deref(),
                models_dev.as_deref().map(std::path::Path::new),
                std::path::Path::new(&publish),
                previous.as_deref().map(std::path::Path::new),
                legacy.as_deref().map(std::path::Path::new),
                source_quotes.as_deref().map(std::path::Path::new),
            )
        }
        Some("-h" | "--help") | None => {
            eprintln!("{USAGE}");
            Ok(())
        }
        Some(other) => bail!("unknown task `{other}`\n\n{USAGE}"),
    }
}
