//! `fastllm upstream ...`: upstreams.

use std::io::{BufRead, IsTerminal};
use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use clap::{Args, Subcommand};
use fastllm_protocol::relay::Protocol;
use fastllm_providers::Provider;
use fastllm_store::{NewUpstream, Store, UpstreamRef};

use crate::commands::audit::audit;
use crate::secret::secret_key;

#[derive(Subcommand)]
pub(crate) enum UpstreamCommand {
    /// Create an upstream, or replace the one with the same name. An upstream
    /// has one upstream key.
    Add(AddArgs),
    /// Create one upstream per upstream key, alike but for the key: the
    /// first named NAME, the others NAME-2, NAME-3, ...
    AddBatch(AddArgs),
    /// List upstreams.
    List,
    /// Enable an upstream.
    Enable {
        /// Upstream id, uid or name.
        upstream: String,
    },
    /// Disable an upstream.
    Disable {
        /// Upstream id, uid or name.
        upstream: String,
    },
    /// Delete an upstream and its key.
    Remove {
        /// Upstream id, uid or name.
        upstream: String,
    },
}

#[derive(Args)]
pub(crate) struct AddArgs {
    /// Unique upstream name.
    name: String,
    /// Upstream protocol (e.g. openai_chat, openai_embeddings, rerank).
    #[arg(long, value_parser = parse_protocol)]
    protocol: Protocol,
    /// Who runs the upstream, e.g. generic (default), deepseek, or tokenspeed.
    /// deepseek enables that vendor's differences from the protocol when
    /// requests are converted. fastllm marks another fastllm gateway: it is
    /// offered to clients of every protocol and always passed through, and
    /// its key is an `sk-fastllm-` token that gateway issued.
    #[arg(long, value_parser = parse_provider, default_value = "generic")]
    provider: Provider,
    /// Upstream base URL, e.g. `https://api.openai.com`.
    #[arg(long)]
    base_url: String,
    /// Served model; repeat for several. `client=upstream` maps a name.
    #[arg(long = "model", required = true)]
    models: Vec<String>,
    /// Outbound HTTP or SOCKS5 proxy URL.
    #[arg(long)]
    proxy: Option<String>,
    #[arg(long)]
    remark: Option<String>,
    /// Most requests in flight at once; `0` removes the limit. Unchanged
    /// when editing an upstream without it.
    #[arg(long)]
    max_concurrency: Option<u64>,
    /// Most conversations served at once: an upstream at the limit takes no
    /// new ones but keeps those it has. `0` removes the limit.
    #[arg(long)]
    max_sessions: Option<u64>,
    /// Create the upstream disabled.
    #[arg(long)]
    disabled: bool,
    /// Read the upstream key from this environment variable (`add-batch`:
    /// several, comma-separated). Without it, it is read from stdin
    /// (`add-batch`: one per line). Keys are never accepted as
    /// command-line arguments, which would leak them into shell history
    /// and process listings.
    #[arg(long)]
    key_env: Option<String>,
}

fn parse_protocol(s: &str) -> Result<Protocol, String> {
    Protocol::from_name(s).ok_or_else(|| {
        let names: Vec<_> = Protocol::ALL.iter().map(|p| p.as_str()).collect();
        format!(
            "unknown protocol `{s}`; expected one of: {}",
            names.join(", ")
        )
    })
}

fn parse_provider(s: &str) -> Result<Provider, String> {
    Provider::from_name(s).ok_or_else(|| {
        let names: Vec<_> = Provider::ALL.iter().map(|p| p.as_str()).collect();
        format!(
            "unknown provider `{s}`; expected one of: {}",
            names.join(", ")
        )
    })
}

/// An upstream as recorded in the audit log: every setting, its key as a
/// hint.
fn upstream_snapshot(c: &fastllm_store::UpstreamRecord) -> serde_json::Value {
    serde_json::json!({
        "id": c.id,
        "uid": c.uid,
        "name": c.name,
        "protocol": c.protocol.as_str(),
        "provider": c.provider.as_str(),
        "base_url": c.base_url,
        "proxy": c.proxy,
        "enabled": c.enabled,
        "settings": c.settings,
        "remark": c.remark,
        "models": c.models.iter().map(|m| serde_json::json!({"model": m.model, "upstream_model": m.upstream_model})).collect::<Vec<_>>(),
        "key": c.key.as_ref().map(|k| serde_json::json!({"id": k.id, "hint": k.hint})),
    })
}

/// The upstream `r` names, as an audit snapshot, if it exists.
pub(crate) async fn find_upstream(
    store: &Store,
    r: &UpstreamRef,
) -> Result<Option<serde_json::Value>> {
    Ok(store
        .load()
        .await?
        .iter()
        .find(|c| match r {
            UpstreamRef::Id(id) => c.id == *id,
            UpstreamRef::Uid(uid) => &c.uid == uid,
            UpstreamRef::Name(name) => &c.name == name,
        })
        .map(upstream_snapshot))
}

fn id_of(v: Option<&serde_json::Value>) -> Option<i64> {
    v.and_then(|v| v["id"].as_i64())
}

#[allow(clippy::print_stdout)]
pub(crate) async fn upstream(database: PathBuf, cmd: UpstreamCommand) -> Result<()> {
    let store = Store::open(&database, secret_key(&database)?)
        .await
        .with_context(|| format!("opening {}", database.display()))?;
    match cmd {
        UpstreamCommand::Add(a) => {
            let mut keys = read_keys(a.key_env.as_deref())?;
            if keys.len() > 1 {
                bail!(
                    "an upstream has one upstream key; got {}. Use `fastllm upstream add-batch` for one upstream per key",
                    keys.len()
                );
            }
            let before = find_upstream(&store, &UpstreamRef::Name(a.name.clone())).await?;
            // Editing keeps the upstream's settings; only the flags given
            // change them. Its order is set per group (`fastllm group add`).
            let existing = store.load().await?.into_iter().find(|c| c.name == a.name);
            let ch = new_upstream(&a, existing.map(|c| c.settings), keys.pop());
            let id = store.upsert(&ch).await?;
            let after = find_upstream(&store, &UpstreamRef::Id(id)).await?;
            let action = if before.is_some() {
                "upstream.update"
            } else {
                "upstream.create"
            };
            audit(&store, action, "upstream", Some(id), before, after).await;
            println!(
                "saved upstream `{}` (id {id}); send SIGHUP to a running gateway to apply",
                a.name
            );
        }
        UpstreamCommand::AddBatch(a) => {
            let keys = read_keys(a.key_env.as_deref())?;
            let ch = new_upstream(&a, None, None);
            let ids = store.create_many(&ch, &keys).await?;
            for &id in &ids {
                let after = find_upstream(&store, &UpstreamRef::Id(id)).await?;
                audit(&store, "upstream.create", "upstream", Some(id), None, after).await;
            }
            println!(
                "created {} upstreams from `{}` (ids {}); add them to groups with `fastllm group add`, then send SIGHUP to a running gateway",
                ids.len(),
                a.name,
                ids.iter()
                    .map(i64::to_string)
                    .collect::<Vec<_>>()
                    .join(", ")
            );
        }
        UpstreamCommand::List => {
            let upstreams = store.load().await?;
            if upstreams.is_empty() {
                println!("no upstreams");
            }
            for c in upstreams {
                let models: Vec<String> = c
                    .models
                    .iter()
                    .map(|m| match &m.upstream_model {
                        Some(u) => format!("{}={u}", m.model),
                        None => m.model.clone(),
                    })
                    .collect();
                let key = c.key.as_ref().map_or("(none)", |k| k.hint.as_str());
                println!(
                    "{:>4}  {} [{}] {}{} {}{}\n      uid:    {}\n      models: {}\n      key:    {}",
                    c.id,
                    c.name,
                    if c.enabled { "on" } else { "off" },
                    c.protocol.as_str(),
                    match c.provider {
                        Provider::Generic => String::new(),
                        p => format!(" ({})", p.as_str()),
                    },
                    c.base_url,
                    c.proxy.map(|p| format!(" proxy={p}")).unwrap_or_default(),
                    c.uid,
                    models.join(", "),
                    key,
                );
            }
        }
        UpstreamCommand::Enable { upstream } => {
            let c = UpstreamRef::parse(&upstream);
            let before = find_upstream(&store, &c).await?;
            store.set_enabled(&c, true).await?;
            let after = find_upstream(&store, &c).await?;
            audit(
                &store,
                "upstream.enable",
                "upstream",
                id_of(before.as_ref()),
                before,
                after,
            )
            .await;
            println!("enabled {c}");
        }
        UpstreamCommand::Disable { upstream } => {
            let c = UpstreamRef::parse(&upstream);
            let before = find_upstream(&store, &c).await?;
            store.set_enabled(&c, false).await?;
            let after = find_upstream(&store, &c).await?;
            audit(
                &store,
                "upstream.disable",
                "upstream",
                id_of(before.as_ref()),
                before,
                after,
            )
            .await;
            println!("disabled {c}");
        }
        UpstreamCommand::Remove { upstream } => {
            let c = UpstreamRef::parse(&upstream);
            let before = find_upstream(&store, &c).await?;
            store.delete(&c).await?;
            audit(
                &store,
                "upstream.delete",
                "upstream",
                id_of(before.as_ref()),
                before,
                None,
            )
            .await;
            println!("removed {c}");
        }
    }
    Ok(())
}

/// The upstream `a` describes, with `settings` (an existing upstream's,
/// edited by the flags given) and `key`.
fn new_upstream(
    a: &AddArgs,
    settings: Option<serde_json::Map<String, serde_json::Value>>,
    key: Option<String>,
) -> NewUpstream {
    let mut settings = settings.unwrap_or_default();
    for (name, v) in [
        ("max_concurrency", a.max_concurrency),
        ("max_sessions", a.max_sessions),
    ] {
        match v {
            Some(0) => {
                settings.remove(name);
            }
            Some(n) => {
                settings.insert(name.into(), n.into());
            }
            None => {}
        }
    }
    NewUpstream {
        name: a.name.clone(),
        protocol: a.protocol,
        provider: a.provider,
        base_url: a.base_url.clone(),
        proxy: a.proxy.clone(),
        enabled: !a.disabled,
        settings,
        remark: a.remark.clone(),
        models: a
            .models
            .iter()
            .map(|m| match m.split_once('=') {
                Some((client, sent_as)) => {
                    (client.trim().to_owned(), Some(sent_as.trim().to_owned()))
                }
                None => (m.trim().to_owned(), None),
            })
            .collect(),
        key,
    }
}

/// Upstream keys from `--key-env` or stdin; never from arguments.
fn read_keys(key_env: Option<&str>) -> Result<Vec<String>> {
    let raw = match key_env {
        Some(var) => {
            std::env::var(var).with_context(|| format!("environment variable {var} is not set"))?
        }
        None => {
            if std::io::stdin().is_terminal() {
                eprintln!("enter the upstream key (add-batch: one per line), then Ctrl-D:");
            }
            let mut s = String::new();
            for line in std::io::stdin().lock().lines() {
                s.push_str(&line?);
                s.push('\n');
            }
            s
        }
    };
    // A service account key file is one key, however many lines it has.
    let keys = fastllm_providers::upstream::split_keys(&raw);
    if keys.is_empty() {
        bail!("no upstream key given (use --key-env or pipe keys on stdin)");
    }
    Ok(keys)
}
