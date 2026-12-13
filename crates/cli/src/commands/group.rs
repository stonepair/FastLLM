//! `fastllm group ...`: upstream groups.

use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use clap::Subcommand;
use fastllm_store::{GroupRef, Store, UpstreamRef};

use crate::commands::audit::audit;
use crate::secret::secret_key;

#[derive(Subcommand)]
pub(crate) enum GroupCommand {
    /// Create a group.
    Create {
        name: String,
        #[arg(long)]
        description: Option<String>,
    },
    /// List groups with their upstreams and the API keys limited to them.
    List,
    /// Add an upstream to a group, or move one already in it. The order is
    /// the group's: the same upstream can lead one group and back up
    /// another.
    Add {
        /// Group id, uid or name.
        group: String,
        /// Upstream id, uid or name.
        upstream: String,
        /// Higher is tried first; upstreams of equal priority share a
        /// level. 0 for a new member; unchanged when moving one without it.
        #[arg(long)]
        priority: Option<i64>,
        /// Its share of its level's traffic: 4 main, 2 standard, 1 light,
        /// 0 standby (no traffic while another upstream of the level
        /// can serve), as the console's tiers. 2 for a new member;
        /// unchanged when moving one without it.
        #[arg(long)]
        weight: Option<u32>,
    },
    /// Remove an upstream from a group.
    Remove {
        /// Group id, uid or name.
        group: String,
        /// Upstream id, uid or name.
        upstream: String,
    },
    /// Rename a group. API keys and upstreams refer to it by id, so nothing
    /// else changes.
    Rename {
        /// Group id, uid or name.
        group: String,
        new_name: String,
    },
    /// Make a group public (every customer account may use it) or private
    /// (only accounts assigned it, with `fastllm user groups`). Turning it
    /// private unbinds it from other accounts' API keys.
    Visibility {
        /// Group id, uid or name.
        group: String,
        /// `public` or `private`.
        #[arg(value_parser = ["public", "private"])]
        visibility: String,
    },
    /// Delete a group. Refused while API keys are limited to it, unless
    /// --force; those API keys then lose its upstreams.
    Delete {
        /// Group id, uid or name.
        group: String,
        #[arg(long)]
        force: bool,
    },
}

/// A group as recorded in the audit log.
fn group_snapshot(g: &fastllm_store::GroupRecord) -> serde_json::Value {
    serde_json::json!({
        "id": g.id,
        "uid": g.uid,
        "name": g.name,
        "description": g.description,
        "created_at": g.created_at,
        "upstreams": g.upstreams.iter().map(|m| serde_json::json!({
            "id": m.upstream, "priority": m.place.priority, "weight": m.place.weight,
        })).collect::<Vec<_>>(),
        "api_keys": g.api_keys,
        "visibility": g.visibility.as_str(),
    })
}

async fn find_group(store: &Store, id: i64) -> Result<Option<serde_json::Value>> {
    Ok(store
        .groups()
        .list()
        .await?
        .iter()
        .find(|g| g.id == id)
        .map(group_snapshot))
}

#[allow(clippy::print_stdout)]
pub(crate) async fn group(database: PathBuf, cmd: GroupCommand) -> Result<()> {
    let store = Store::open(&database, secret_key(&database)?)
        .await
        .with_context(|| format!("opening {}", database.display()))?;
    let groups = store.groups();
    const APPLY: &str = "send SIGHUP to a running gateway to apply";
    match cmd {
        GroupCommand::Create { name, description } => {
            let id = groups.create(&name, description.as_deref()).await?;
            let after = find_group(&store, id).await?;
            audit(&store, "group.create", "group", Some(id), None, after).await;
            println!("created group {id} `{}`", name.trim());
        }
        GroupCommand::List => {
            let list = groups.list().await?;
            if list.is_empty() {
                println!("no groups");
            }
            let names: std::collections::HashMap<i64, String> = store
                .load()
                .await?
                .into_iter()
                .map(|c| (c.id, c.name))
                .collect();
            for g in list {
                // In the group's failover order.
                let mut members = g.upstreams.clone();
                members.sort_by_key(|m| {
                    (
                        std::cmp::Reverse(m.place.priority),
                        std::cmp::Reverse(m.place.weight),
                    )
                });
                let upstreams: Vec<String> = members
                    .iter()
                    .map(|m| {
                        let id = m.upstream;
                        let name = names
                            .get(&id)
                            .map_or_else(|| id.to_string(), |n| format!("{id} {n}"));
                        format!(
                            "{name} (priority {}, weight {} {})",
                            m.place.priority,
                            m.place.weight,
                            tier_name(m.place.weight)
                        )
                    })
                    .collect();
                let api_keys: Vec<String> = g.api_keys.iter().map(i64::to_string).collect();
                println!(
                    "{:>4}  {} [{}]{}\n      uid:      {}\n      upstreams: {}\n      API keys:   {}",
                    g.id,
                    g.name,
                    g.visibility.as_str(),
                    g.description
                        .map(|d| format!("  ({d})"))
                        .unwrap_or_default(),
                    g.uid,
                    if upstreams.is_empty() {
                        "none".to_owned()
                    } else {
                        upstreams.join(", ")
                    },
                    if api_keys.is_empty() {
                        "none".to_owned()
                    } else {
                        api_keys.join(", ")
                    },
                );
            }
        }
        GroupCommand::Add {
            group,
            upstream,
            priority,
            weight,
        } => {
            let (g, c) = (GroupRef::parse(&group), UpstreamRef::parse(&upstream));
            let id = groups.resolve(&g).await?;
            let before = find_group(&store, id).await?;
            let upstream_id = store
                .load()
                .await?
                .into_iter()
                .find(|ch| match &c {
                    UpstreamRef::Id(i) => ch.id == *i,
                    UpstreamRef::Uid(u) => &ch.uid == u,
                    UpstreamRef::Name(n) => &ch.name == n,
                })
                .map(|ch| ch.id);
            let now = groups
                .list()
                .await?
                .into_iter()
                .find(|x| x.id == id)
                .and_then(|x| {
                    x.upstreams
                        .into_iter()
                        .find(|m| Some(m.upstream) == upstream_id)
                })
                .map_or(fastllm_store::DEFAULT_PLACE, |m| m.place);
            let place = fastllm_store::Place {
                priority: priority.unwrap_or(now.priority),
                weight: weight.unwrap_or(now.weight),
            };
            groups.add_upstream(&g, &c, place).await?;
            let after = find_group(&store, id).await?;
            audit(&store, "group.update", "group", Some(id), before, after).await;
            println!("added {c} to {g}; {APPLY}");
        }
        GroupCommand::Remove { group, upstream } => {
            let (g, c) = (GroupRef::parse(&group), UpstreamRef::parse(&upstream));
            let id = groups.resolve(&g).await?;
            let before = find_group(&store, id).await?;
            groups.remove_upstream(&g, &c).await?;
            let after = find_group(&store, id).await?;
            audit(&store, "group.update", "group", Some(id), before, after).await;
            println!("removed {c} from {g}; {APPLY}");
        }
        GroupCommand::Rename { group, new_name } => {
            let g = GroupRef::parse(&group);
            let id = groups.resolve(&g).await?;
            let before = find_group(&store, id).await?;
            groups.rename(&g, &new_name).await?;
            let after = find_group(&store, id).await?;
            audit(&store, "group.update", "group", Some(id), before, after).await;
            println!("renamed {g} to `{}`", new_name.trim());
        }
        GroupCommand::Visibility { group, visibility } => {
            let g = GroupRef::parse(&group);
            let id = groups.resolve(&g).await?;
            let v = fastllm_store::GroupVisibility::from_name(&visibility)
                .context("visibility must be public or private")?;
            let before = find_group(&store, id).await?;
            let unbound = groups.set_visibility(&g, v).await?;
            let after = find_group(&store, id).await?;
            audit(&store, "group.update", "group", Some(id), before, after).await;
            println!("{g} is now {visibility}; {APPLY}");
            if !unbound.is_empty() {
                println!("unbound from API keys {unbound:?}, whose accounts are not assigned it");
            }
        }
        GroupCommand::Delete { group, force } => {
            let g = GroupRef::parse(&group);
            let id = groups.resolve(&g).await?;
            let before = find_group(&store, id).await?;
            if let Some(in_use) = groups.delete(&g, force).await? {
                let ids: Vec<String> = in_use.api_keys.iter().map(i64::to_string).collect();
                bail!(
                    "{g} is used by API keys {}; they would lose its upstreams. \
                     Re-run with --force to delete it anyway",
                    ids.join(", ")
                );
            }
            audit(&store, "group.delete", "group", Some(id), before, None).await;
            println!("deleted {g}; {APPLY}");
        }
    }
    Ok(())
}

/// The console's name for a weight: its traffic tier.
fn tier_name(weight: u32) -> &'static str {
    match weight {
        0 => "standby",
        1 => "light",
        2 => "standard",
        4 => "main",
        _ => "custom",
    }
}
