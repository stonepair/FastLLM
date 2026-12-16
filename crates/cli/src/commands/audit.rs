//! The audit log: recording command-line changes, and `fastllm audit`.

use std::path::PathBuf;

use anyhow::{Context, Result};
use fastllm_store::Store;

use crate::secret::secret_key;
use fastllm_core::clock::unix_secs;

use crate::util::ago_or_in;

/// Who ran the command, for the audit log: `user@host`, as far as the
/// environment says. Shown to people, never trusted.
fn cli_client() -> Option<String> {
    let user = ["USER", "LOGNAME", "USERNAME"]
        .iter()
        .find_map(|v| std::env::var(v).ok().filter(|s| !s.is_empty()));
    let host = std::env::var("HOSTNAME")
        .ok()
        .or_else(|| std::fs::read_to_string("/etc/hostname").ok())
        .or_else(|| std::env::var("COMPUTERNAME").ok())
        .map(|h| h.trim().to_owned())
        .filter(|h| !h.is_empty());
    match (user, host) {
        (Some(u), Some(h)) => Some(format!("{u}@{h}")),
        (Some(u), None) => Some(u),
        (None, Some(h)) => Some(format!("@{h}")),
        (None, None) => None,
    }
}

/// Records a command-line change in the audit log. The command has
/// already succeeded; a failure here is reported but does not fail it.
pub(crate) async fn audit(
    store: &Store,
    action: &'static str,
    object_type: &'static str,
    object_id: Option<i64>,
    before: Option<serde_json::Value>,
    after: Option<serde_json::Value>,
) {
    record(
        &store.audit_log(),
        action,
        object_type,
        object_id,
        before,
        after,
    )
    .await;
}

pub(crate) async fn record(
    log: &fastllm_store::AuditLog,
    action: &'static str,
    object_type: &'static str,
    object_id: Option<i64>,
    before: Option<serde_json::Value>,
    after: Option<serde_json::Value>,
) {
    let entry = fastllm_store::AuditEntry {
        actor: fastllm_store::Actor::Cli,
        member: None,
        source: fastllm_store::Source::Cli,
        client: cli_client(),
        ip: None,
        action,
        object_type,
        object_id,
        before,
        after,
    };
    if let Err(e) = log.record(&entry).await {
        eprintln!("warning: could not write the audit log: {e}");
    }
}

#[allow(clippy::print_stdout)]
pub(crate) async fn audit_log(
    database: PathBuf,
    limit: u32,
    object_type: Option<String>,
) -> Result<()> {
    let store = Store::open(&database, secret_key(&database)?)
        .await
        .with_context(|| format!("opening {}", database.display()))?;
    let rows = store
        .audit_log()
        .list(&fastllm_store::AuditQuery {
            limit,
            object_type: object_type.into_iter().collect(),
            ..Default::default()
        })
        .await?;
    if rows.is_empty() {
        println!("no audit entries");
    }
    let now_ms = unix_secs() * 1000;
    for r in rows {
        let who = match &r.actor {
            fastllm_store::Actor::AdminToken => "admin token".to_owned(),
            fastllm_store::Actor::Session(id) => format!("web login {id}"),
            fastllm_store::Actor::Cli => "cli".to_owned(),
            fastllm_store::Actor::AccessToken(name) => format!("access token {name}"),
            fastllm_store::Actor::Anonymous => "anonymous".to_owned(),
        };
        let object = r.object_id.map_or_else(
            || r.object_type.clone(),
            |id| format!("{} {id}", r.object_type),
        );
        let changed = changed_fields(r.before.as_ref(), r.after.as_ref());
        println!(
            "{:>5}  {} ago  {:<22} {:<12} by {who}{}{}",
            r.id,
            ago_or_in((now_ms - r.created_at) / 1000),
            r.action,
            object,
            r.ip.map(|ip| format!(" from {ip}")).unwrap_or_default(),
            if changed.is_empty() {
                String::new()
            } else {
                format!("\n       changed: {}", changed.join(", "))
            },
        );
    }
    Ok(())
}

/// Top-level fields whose value differs between two snapshots.
fn changed_fields(
    before: Option<&serde_json::Value>,
    after: Option<&serde_json::Value>,
) -> Vec<String> {
    let (Some(serde_json::Value::Object(b)), Some(serde_json::Value::Object(a))) = (before, after)
    else {
        return Vec::new();
    };
    let mut keys: Vec<&String> = b.keys().chain(a.keys()).collect();
    keys.sort();
    keys.dedup();
    keys.into_iter()
        .filter(|k| b.get(*k) != a.get(*k))
        .map(|k| match (b.get(k), a.get(k)) {
            (Some(x), Some(y)) => format!("{k} {x} -> {y}"),
            _ => k.clone(),
        })
        .collect()
}
