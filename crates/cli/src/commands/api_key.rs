//! `fastllm api-key ...`: client API keys.

use std::path::PathBuf;

use anyhow::{Context, Result};
use clap::Subcommand;
use fastllm_store::{ApiKeyScope, GroupRef, Store};

use crate::commands::audit::audit;
use crate::secret::secret_key;
use fastllm_core::clock::unix_secs;

use crate::util::{ago_or_in, parse_usd};

#[derive(Subcommand)]
pub(crate) enum ApiKeyCommand {
    /// Create an API key and print it. It can be copied again from the console.
    Create {
        /// A label, e.g. who or what uses the API key.
        name: String,
        /// Lifetime such as `90d`, `12h` or `30m`; never expires if omitted.
        #[arg(long, value_parser = parse_lifetime)]
        expires_in: Option<u64>,
        /// The group the API key may use (id, uid or name); repeat for
        /// several. At least one is required.
        #[arg(long = "group", required = true)]
        groups: Vec<String>,
        /// The account billed for its requests (id or name): a customer's,
        /// or an admin's own (named after them). Every API key is billed.
        #[arg(long)]
        user: String,
    },
    /// List API keys. Secrets are not stored, so only hints are shown.
    List,
    /// Enable an API key.
    Enable { id: i64 },
    /// Disable an API key; requests using it are refused.
    Disable { id: i64 },
    /// Delete an API key.
    Delete { id: i64 },
    /// Bill an API key to another account, optionally capping what it may
    /// spend.
    Owner {
        id: i64,
        /// Account id or name.
        #[arg(long)]
        user: String,
        /// Most the API key may spend in total, in USD.
        #[arg(long, value_parser = parse_usd)]
        limit: Option<i64>,
    },
    /// Limit how many requests an API key may send per minute.
    Rpm {
        id: i64,
        /// Requests per minute; omit to remove the limit.
        limit: Option<u32>,
    },
    /// Limit how many tokens (input plus output) an API key may use per minute.
    Tpm {
        id: i64,
        /// Tokens per minute; omit to remove the limit.
        limit: Option<u64>,
    },
    /// Change which groups an API key may use.
    Scope {
        id: i64,
        /// The group the API key may use; repeat for several.
        #[arg(long = "group", required = true)]
        groups: Vec<String>,
    },
}

/// Seconds in a lifetime like `90d`, `12h`, `30m` or `45s`.
fn parse_lifetime(s: &str) -> Result<u64, String> {
    let s = s.trim();
    let (num, unit) = s.split_at(s.len().saturating_sub(1));
    let per = match unit {
        "d" => 86_400,
        "h" => 3_600,
        "m" => 60,
        "s" => 1,
        _ => {
            return Err(format!(
                "`{s}`: expected a number and d, h, m or s, e.g. 90d"
            ));
        }
    };
    match num.parse::<u64>() {
        Ok(n) if n > 0 => n
            .checked_mul(per)
            .ok_or_else(|| format!("`{s}` is too long")),
        _ => Err(format!("`{s}`: expected a positive number before the unit")),
    }
}

/// An API key as recorded in the audit log; the same fields the admin API
/// shows, never the secret.
fn api_key_snapshot(t: &fastllm_store::ApiKeyRecord) -> serde_json::Value {
    serde_json::json!({
        "id": t.id,
        "name": t.name,
        "hint": t.hint,
        "enabled": t.enabled,
        "expires_at": t.expires_at,
        "created_at": t.created_at,
        "last_used_at": t.last_used_at,
        "groups": match &t.scope {
            ApiKeyScope::Groups(g) => serde_json::json!(g),
        },
        "user_id": t.user_id,
        "spend_limit": t.spend_limit,
        "spent": t.spent,
        "rpm_limit": t.rpm_limit,
        "tpm_limit": t.tpm_limit,
    })
}

async fn find_api_key(store: &Store, id: i64) -> Result<Option<serde_json::Value>> {
    Ok(store
        .api_keys()
        .list()
        .await?
        .iter()
        .find(|t| t.id == id)
        .map(api_key_snapshot))
}

#[allow(clippy::print_stdout)]
pub(crate) async fn api_key(database: PathBuf, cmd: ApiKeyCommand) -> Result<()> {
    let store = Store::open(&database, secret_key(&database)?)
        .await
        .with_context(|| format!("opening {}", database.display()))?;
    let api_keys = store.api_keys();
    let groups = store.groups();
    let scope = async |names: &[String]| -> Result<ApiKeyScope> {
        let mut ids = Vec::new();
        for n in names {
            ids.push(groups.resolve(&GroupRef::parse(n)).await?);
        }
        ids.sort_unstable();
        ids.dedup();
        Ok(ApiKeyScope::Groups(ids))
    };
    const APPLY: &str = "send SIGHUP to a running gateway to apply";
    match cmd {
        ApiKeyCommand::Create {
            name,
            expires_in,
            groups: names,
            user,
        } => {
            let expires_at = expires_in
                .map(|secs| unix_secs().saturating_add(i64::try_from(secs).unwrap_or(i64::MAX)));
            let scope = scope(&names).await?;
            let account = store.billing().resolve_user(&user).await?;
            let created = api_keys
                .create_scoped(&name, expires_at, &scope, account)
                .await?;
            let id = created.record.id;
            audit(
                &store,
                "api_key.create",
                "api_key",
                Some(id),
                None,
                Some(api_key_snapshot(&created.record)),
            )
            .await;
            // The secret alone on stdout, so `$(fastllm api-key create x)`
            // captures exactly the API key; the rest goes to stderr.
            println!("{}", created.api_key);
            eprintln!(
                "created API key {} `{}`{}. It can be copied again from the console. {APPLY}.",
                created.record.id,
                created.record.name,
                expires_at
                    .map(|e| format!(", expires in {}", ago_or_in(e - unix_secs())))
                    .unwrap_or_default(),
            );
        }
        ApiKeyCommand::List => {
            let list = api_keys.list().await?;
            if list.is_empty() {
                println!("no API keys");
            }
            let now = unix_secs();
            for t in list {
                let state = match t.expires_at {
                    _ if !t.enabled => "off".to_owned(),
                    Some(e) if e <= now => "expired".to_owned(),
                    Some(e) => format!("on, expires in {}", ago_or_in(e - now)),
                    None => "on".to_owned(),
                };
                let used = t.last_used_at.map_or_else(
                    || "never".to_owned(),
                    |u| format!("{} ago", ago_or_in(now - u)),
                );
                let access = match &t.scope {
                    ApiKeyScope::Groups(g) if g.is_empty() => "no upstreams (no groups)".to_owned(),
                    ApiKeyScope::Groups(g) => format!(
                        "groups {}",
                        g.iter().map(i64::to_string).collect::<Vec<_>>().join(", ")
                    ),
                };
                println!(
                    "{:>4}  {}  {}  [{state}]  {access}  last used: {used}",
                    t.id, t.hint, t.name
                );
            }
        }
        ApiKeyCommand::Enable { id } => {
            let before = find_api_key(&store, id).await?;
            let after = api_key_snapshot(&api_keys.set_enabled(id, true).await?);
            audit(
                &store,
                "api_key.update",
                "api_key",
                Some(id),
                before,
                Some(after),
            )
            .await;
            println!("enabled API key {id}; {APPLY}");
        }
        ApiKeyCommand::Disable { id } => {
            let before = find_api_key(&store, id).await?;
            let after = api_key_snapshot(&api_keys.set_enabled(id, false).await?);
            audit(
                &store,
                "api_key.update",
                "api_key",
                Some(id),
                before,
                Some(after),
            )
            .await;
            println!("disabled API key {id}; {APPLY}");
        }
        ApiKeyCommand::Delete { id } => {
            let before = find_api_key(&store, id).await?;
            api_keys.delete(id).await?;
            audit(&store, "api_key.delete", "api_key", Some(id), before, None).await;
            println!("deleted API key {id}; {APPLY}");
        }
        ApiKeyCommand::Rpm { id, limit } => {
            let before = find_api_key(&store, id).await?;
            api_keys.set_rpm_limit(id, limit).await?;
            let after = find_api_key(&store, id).await?;
            audit(&store, "api_key.update", "api_key", Some(id), before, after).await;
            match limit {
                Some(n) => println!("API key {id} may send {n} requests per minute; {APPLY}"),
                None => println!("API key {id} has no rate limit; {APPLY}"),
            }
        }
        ApiKeyCommand::Tpm { id, limit } => {
            let before = find_api_key(&store, id).await?;
            api_keys.set_tpm_limit(id, limit).await?;
            let after = find_api_key(&store, id).await?;
            audit(&store, "api_key.update", "api_key", Some(id), before, after).await;
            match limit {
                Some(n) => println!("API key {id} may use {n} API keys per minute; {APPLY}"),
                None => println!("API key {id} has no API key limit; {APPLY}"),
            }
        }
        ApiKeyCommand::Owner { id, user, limit } => {
            let owner = store.billing().resolve_user(&user).await?;
            let before = find_api_key(&store, id).await?;
            store.billing().set_api_key_owner(id, owner, limit).await?;
            let after = find_api_key(&store, id).await?;
            audit(&store, "api_key.update", "api_key", Some(id), before, after).await;
            println!("API key {id} is billed to account {owner}; {APPLY}");
        }
        ApiKeyCommand::Scope { id, groups: names } => {
            let scope = scope(&names).await?;
            let before = find_api_key(&store, id).await?;
            let after = api_key_snapshot(&api_keys.set_scope(id, &scope).await?);
            audit(
                &store,
                "api_key.update",
                "api_key",
                Some(id),
                before,
                Some(after),
            )
            .await;
            println!("updated API key {id}; {APPLY}");
        }
    }
    Ok(())
}
