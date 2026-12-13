//! `fastllm settings ...`: the platform's settings.

use std::path::PathBuf;

use anyhow::{Context, Result};
use clap::Subcommand;
use fastllm_core::settings::{self, Level};
use fastllm_store::{SettingsScope, Store};
use serde_json::Value;

use crate::commands::audit::audit;
use crate::secret::secret_key;

#[derive(Subcommand)]
pub(crate) enum SettingsCommand {
    /// List every platform setting, its value and its default.
    List,
    /// Print one setting's value.
    Get { key: String },
    /// Change a setting. VALUE is JSON (`true`, `30`, `"+08:00"`); a
    /// bare word that is not JSON is taken as a string, so `+08:00` works.
    Set {
        key: String,
        /// May start with `-`, e.g. `-05:30`.
        #[arg(allow_hyphen_values = true)]
        value: String,
    },
    /// Put a setting back to its default.
    Reset { key: String },
}

fn parse_value(raw: &str) -> Value {
    serde_json::from_str(raw).unwrap_or_else(|_| Value::String(raw.to_owned()))
}

#[allow(clippy::print_stdout)]
pub(crate) async fn settings_cmd(database: PathBuf, cmd: SettingsCommand) -> Result<()> {
    let store = Store::open(&database, secret_key(&database)?)
        .await
        .with_context(|| format!("opening {}", database.display()))?;
    const APPLY: &str = "send SIGHUP to a running gateway to apply";
    let s = store.settings();
    let scope = SettingsScope::Platform;
    let change = match cmd {
        SettingsCommand::List => {
            let values = s.values(scope).await?;
            for d in settings::of(Level::Platform) {
                let value = values.get(d.key);
                let default = d.default_value();
                if value == default {
                    println!("{} = {value}", d.key);
                } else {
                    println!("{} = {value}  (default {default})", d.key);
                }
            }
            return Ok(());
        }
        SettingsCommand::Get { key } => {
            anyhow::ensure!(
                settings::find(Level::Platform, &key).is_some(),
                "unknown setting `{key}`"
            );
            println!("{}", s.values(scope).await?.get(&key));
            return Ok(());
        }
        SettingsCommand::Set { key, value } => (key, Some(parse_value(&value))),
        SettingsCommand::Reset { key } => (key, None),
    };
    let done = s.set(scope, std::slice::from_ref(&change)).await?;
    let Some(c) = done.into_iter().next() else {
        println!("{} unchanged", change.0);
        return Ok(());
    };
    let default =
        settings::find(Level::Platform, &c.key).map_or(Value::Null, |d| d.default_value());
    let side = |v: Option<Value>| serde_json::json!({ c.key.clone(): v.unwrap_or_else(|| default.clone()) });
    audit(
        &store,
        "settings.update",
        "settings",
        None,
        Some(side(c.before.clone())),
        Some(side(c.after.clone())),
    )
    .await;
    let now = s.values(scope).await?.get(&c.key);
    println!("{} = {now}; {APPLY}", c.key);
    Ok(())
}
