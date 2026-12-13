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
  update-prices <litellm json> [YYYY-MM-DD] [--release-dates <models.dev api.json>]
                rewrite the built-in price catalog from litellm's
                model_prices_and_context_window.json, with release dates
                from models.dev's api.json when given";

fn main() -> Result<()> {
    let task = std::env::args().nth(1);
    match task.as_deref() {
        Some("check-specs") => spec_check::run(&spec_check::workspace_root(), mappings::SUITES),
        Some("extract-examples") => extract_examples::run(&spec_check::workspace_root()),
        Some("gen-ts") => {
            let check = std::env::args().nth(2).as_deref() == Some("--check");
            gen_ts::run(&spec_check::workspace_root(), check)
        }
        Some("update-prices") => {
            let args: Vec<String> = std::env::args().skip(2).collect();
            let mut file = None;
            let mut date = None;
            let mut dates = None;
            let mut it = args.iter();
            while let Some(a) = it.next() {
                match a.as_str() {
                    "--release-dates" => dates = it.next().cloned(),
                    _ if file.is_none() => file = Some(a.clone()),
                    _ => date = Some(a.clone()),
                }
            }
            let Some(file) = file else {
                bail!(
                    "usage: cargo xtask update-prices <litellm json> [YYYY-MM-DD] \
                     [--release-dates <models.dev api.json>]"
                );
            };
            prices::run(
                &spec_check::workspace_root(),
                std::path::Path::new(&file),
                date.as_deref(),
                dates.as_deref().map(std::path::Path::new),
            )
        }
        Some("-h" | "--help") | None => {
            eprintln!("{USAGE}");
            Ok(())
        }
        Some(other) => bail!("unknown task `{other}`\n\n{USAGE}"),
    }
}
