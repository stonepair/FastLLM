//! `fastllm admin ...`: the platform's console members.

use std::io::{BufRead, IsTerminal};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use clap::Subcommand;
use fastllm_store::{NetworkStore, Store, StoreError};

use crate::commands::audit::{audit, record};
use crate::secret::secret_key;
use fastllm_core::clock::unix_secs;

use crate::util::ago_or_in;

#[derive(Subcommand)]
pub(crate) enum AdminCommand {
    /// Create a console member. The password is read from stdin (or
    /// `--password-env`), never taken as an argument.
    Create {
        username: String,
        /// `owner`, `operator` or `viewer`. The first member must be an
        /// owner.
        #[arg(long, default_value = "owner")]
        role: String,
        /// Read the password from this environment variable.
        #[arg(long)]
        password_env: Option<String>,
    },
    /// List console members.
    List,
    /// Set a member's password (read from stdin or `--password-env`); their console logins end.
    Password {
        username: String,
        #[arg(long)]
        password_env: Option<String>,
    },
    /// Change a member's role.
    Role { username: String, role: String },
    /// Let a member sign in again.
    Enable { username: String },
    /// Stop a member from signing in; their sessions end at once.
    Disable { username: String },
    /// Delete a member.
    Delete { username: String },
}

/// A password from `env`, or the first line of stdin.
pub(crate) fn read_password(env: Option<&str>) -> Result<String> {
    let raw = match env {
        Some(var) => {
            std::env::var(var).with_context(|| format!("environment variable {var} is not set"))?
        }
        None => {
            if std::io::stdin().is_terminal() {
                eprintln!("enter the password, then Enter (it is shown as you type):");
            }
            let mut line = String::new();
            std::io::stdin().lock().read_line(&mut line)?;
            line
        }
    };
    let p = raw.trim_end_matches(['\r', '\n']).to_owned();
    fastllm_core::password::check(&p)?;
    Ok(p)
}

#[allow(clippy::print_stdout)]
pub(crate) async fn init_admin(
    database: Option<&Path>,
    database_url: Option<&str>,
    username: &str,
    password_env: Option<&str>,
) -> Result<()> {
    let (members, log) = if let Some(url) = database_url {
        let store = NetworkStore::open_with_limit(url, 1)
            .await
            .context("opening the network database")?;
        (store.members(), store.audit_log())
    } else {
        let path = crate::sqlite_database(database)?;
        let store = Store::open(&path, secret_key(&path)?)
            .await
            .with_context(|| format!("opening {}", path.display()))?;
        (store.members(), store.audit_log())
    };
    if members.platform_has_members().await? {
        println!("the console is already set up");
        return Ok(());
    }

    let password = read_password(password_env)?;
    let hashed = fastllm_core::password::hash(&password)?;
    let platform = members.platform_account().await?;
    let id = match members
        .create_first(platform, username, None, &hashed)
        .await
    {
        Ok(id) => id,
        Err(StoreError::AlreadySetUp) => {
            println!("the console is already set up");
            return Ok(());
        }
        Err(error) => return Err(error.into()),
    };
    let member = members.get(id).await?;
    record(
        &log,
        "member.create",
        "member",
        Some(id),
        None,
        Some(serde_json::json!({"username": member.username, "role": "owner", "setup": true})),
    )
    .await;
    println!(
        "created owner `{}`; sign in to the console with it",
        member.username
    );
    Ok(())
}

#[allow(clippy::print_stdout)]
pub(crate) async fn admin(database: PathBuf, cmd: AdminCommand) -> Result<()> {
    use fastllm_store::MemberRole;
    let store = Store::open(&database, secret_key(&database)?)
        .await
        .with_context(|| format!("opening {}", database.display()))?;
    let members = store.members();
    let platform = members.platform_account().await?;
    let role_of = |s: &str| {
        MemberRole::from_name(s.trim())
            .filter(|r| r.fits(true))
            .with_context(|| format!("role must be owner, operator or viewer, not `{s}`"))
    };
    let find = |name: String| {
        let members = members.clone();
        async move {
            let identity = members.identity_by_name(&name).await?;
            match identity {
                Some(i) => match members.membership(i.id, platform).await? {
                    Some(m) => Ok(m),
                    None => anyhow::bail!("`{name}` is not a console member"),
                },
                None => anyhow::bail!("no console member `{name}`"),
            }
        }
    };
    let snap = |m: &fastllm_store::MemberRecord| {
        serde_json::json!({"id": m.id, "username": m.username, "role": m.role.as_str(),
                           "enabled": m.enabled})
    };
    match cmd {
        AdminCommand::Create {
            username,
            role,
            password_env,
        } => {
            let role = role_of(&role)?;
            if !members.platform_has_members().await? && role != MemberRole::Owner {
                anyhow::bail!("the first member must be an owner");
            }
            let password = read_password(password_env.as_deref())?;
            let hashed = fastllm_core::password::hash(&password)?;
            let id = members
                .create(platform, &username, None, &hashed, role)
                .await?;
            let m = members.get(id).await?;
            audit(
                &store,
                "member.create",
                "member",
                Some(id),
                None,
                Some(snap(&m)),
            )
            .await;
            println!(
                "created {} `{}`; sign in to the console with it",
                role.as_str(),
                m.username
            );
        }
        AdminCommand::List => {
            let list = members.list(Some(platform)).await?;
            if list.is_empty() {
                println!(
                    "no members; open the console to create the first one, or run `fastllm admin create`"
                );
            }
            for m in list {
                println!(
                    "{:>4}  {}  [{}{}]  last login {}",
                    m.id,
                    m.username,
                    m.role.as_str(),
                    if m.enabled { "" } else { ", disabled" },
                    m.last_login_at
                        .map_or_else(|| "never".to_owned(), |t| ago_or_in(t - unix_secs())),
                );
            }
        }
        AdminCommand::Password {
            username,
            password_env,
        } => {
            let m = find(username).await?;
            let password = read_password(password_env.as_deref())?;
            let hashed = fastllm_core::password::hash(&password)?;
            let ended = members
                .update_identity(m.identity_id, None, None, Some(&hashed), None)
                .await?;
            audit(&store, "member.password", "member", Some(m.id), None, None).await;
            println!(
                "set the password of `{}`{}",
                m.username,
                signed_out(ended.len())
            );
        }
        AdminCommand::Role { username, role } => {
            let m = find(username).await?;
            members.update(m.id, Some(role_of(&role)?), None).await?;
            let after = members.get(m.id).await?;
            audit(
                &store,
                "member.update",
                "member",
                Some(m.id),
                Some(snap(&m)),
                Some(snap(&after)),
            )
            .await;
            println!("`{}` is now {}", after.username, after.role.as_str());
        }
        AdminCommand::Enable { username } => {
            set_member_enabled(&store, find(username).await?, true).await?
        }
        AdminCommand::Disable { username } => {
            set_member_enabled(&store, find(username).await?, false).await?
        }
        AdminCommand::Delete { username } => {
            let m = find(username).await?;
            members.delete(m.id).await?;
            // A platform login is for the platform only.
            members
                .update_identity(m.identity_id, None, Some(false), None, None)
                .await?;
            audit(
                &store,
                "member.delete",
                "member",
                Some(m.id),
                Some(snap(&m)),
                None,
            )
            .await;
            println!("deleted `{}`", m.username);
        }
    }
    Ok(())
}

#[allow(clippy::print_stdout)]
async fn set_member_enabled(
    store: &Store,
    m: fastllm_store::MemberRecord,
    enabled: bool,
) -> Result<()> {
    let snap = |m: &fastllm_store::MemberRecord| {
        serde_json::json!({"id": m.id, "username": m.username, "role": m.role.as_str(),
                           "enabled": m.enabled})
    };
    // A platform login and its membership go together.
    let ended = store
        .members()
        .update_identity(m.identity_id, None, Some(enabled), None, None)
        .await?;
    store.members().update(m.id, None, Some(enabled)).await?;
    let after = store.members().get(m.id).await?;
    audit(
        store,
        "member.update",
        "member",
        Some(m.id),
        Some(snap(&m)),
        Some(snap(&after)),
    )
    .await;
    println!(
        "{} `{}`{}",
        if enabled { "enabled" } else { "disabled" },
        m.username,
        signed_out(ended.len())
    );
    Ok(())
}

/// What a change that ends console logins tells the operator. A running
/// gateway refuses them at the next request.
fn signed_out(n: usize) -> String {
    match n {
        0 => String::new(),
        1 => "; signed out of 1 console login".to_owned(),
        n => format!("; signed out of {n} console logins"),
    }
}
