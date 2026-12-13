//! `fastllm user ...`: paying accounts, their balance, quotas and groups.

use std::path::PathBuf;

use anyhow::{Context, Result};
use clap::Subcommand;
use fastllm_store::{GroupRef, Store};

use crate::commands::admin::read_password;
use crate::commands::audit::audit;
use crate::secret::secret_key;
use crate::util::{parse_usd, usd};

#[derive(Subcommand)]
pub(crate) enum UserCommand {
    /// Create an account with its owner, who can sign in at once.
    ///
    /// Examples:
    ///   fastllm user create alice --owner alice --new-owner   (password from stdin)
    ///   fastllm user create acme --team --owner alice          (an existing login)
    Create {
        name: String,
        /// The owner's username: an existing login, or a new one with
        /// --new-owner.
        #[arg(long)]
        owner: String,
        /// Create the owner's login; its password is read from stdin or
        /// --password-env.
        #[arg(long)]
        new_owner: bool,
        /// Read the new owner's password from this environment variable.
        #[arg(long)]
        password_env: Option<String>,
        /// A team account (members by invitation) rather than a personal
        /// one.
        #[arg(long)]
        team: bool,
        /// Starting balance in USD, e.g. 20 or 0.5.
        #[arg(long, value_parser = parse_usd)]
        balance: Option<i64>,
        /// Make the user an admin.
        #[arg(long)]
        admin: bool,
    },
    /// List users with their balances.
    List,
    /// Add to a user's balance (negative to deduct), in USD.
    Topup {
        /// User id or name.
        user: String,
        #[arg(value_parser = parse_usd, allow_hyphen_values = true)]
        usd: i64,
    },
    /// Let a user's API keys be used again.
    Enable { user: String },
    /// Refuse every request from a user's API keys.
    Disable { user: String },
    /// Delete a user. Its API keys are kept but no longer billed.
    Delete { user: String },
    /// Set how an account pays and what it may spend. Only the flags
    /// given change.
    ///
    /// Examples:
    ///   fastllm user quota acme --billing postpaid --period month --period-quota 500
    ///   fastllm user quota alice --quota 100
    ///   fastllm user quota acme --period none
    Quota {
        /// Account id or name.
        user: String,
        /// `prepaid` (refused once the balance is spent) or `postpaid`
        /// (only quotas bound it).
        #[arg(long)]
        billing: Option<String>,
        /// Lifetime cap in USD, or `none`.
        #[arg(long)]
        quota: Option<String>,
        /// `day`, `week` or `month` (calendar, in the time_zone setting), or
        /// `none` to remove the period quota.
        #[arg(long)]
        period: Option<String>,
        /// Cap per period in USD; needs --period unless one is set.
        #[arg(long, value_parser = parse_usd)]
        period_quota: Option<i64>,
        /// Percent of the period quota at which to flag the account.
        #[arg(long)]
        alert_at: Option<u8>,
    },
    /// Set an account's limits: per-minute requests and tokens shared by
    /// all its API keys, and how many members it may have. Only the flags
    /// given change.
    ///
    /// Example: fastllm user limits acme --rpm 600 --tpm 2000000 --members 20
    Limits {
        /// Account id or name.
        user: String,
        /// Requests per minute, or `none`.
        #[arg(long)]
        rpm: Option<String>,
        /// Tokens (input plus output, cache reads excluded) per minute, or
        /// `none`.
        #[arg(long)]
        tpm: Option<String>,
        /// Most members the account may have, or `none`.
        #[arg(long)]
        members: Option<String>,
    },
    /// Set the groups an account's API keys may use. Groups left out are
    /// unbound from the account's API keys.
    ///
    /// Example: fastllm user groups acme --group enterprise --group shared
    Groups {
        /// Account id or name.
        user: String,
        /// Group id, uid or name; repeat for more. None: no group.
        #[arg(long = "group")]
        groups: Vec<String>,
    },
}

/// A rate limit: a whole number above 0, or `none` to remove it.
fn parse_limit<T: std::str::FromStr>(s: &str) -> anyhow::Result<Option<T>> {
    let s = s.trim();
    if s.eq_ignore_ascii_case("none") {
        return Ok(None);
    }
    s.parse()
        .ok()
        .map(Some)
        .with_context(|| format!("`{s}` is not a whole number or `none`"))
}

#[allow(clippy::print_stdout)]
pub(crate) async fn user(database: PathBuf, cmd: UserCommand) -> Result<()> {
    let store = Store::open(&database, secret_key(&database)?)
        .await
        .with_context(|| format!("opening {}", database.display()))?;
    let b = store.billing();
    let snap = |u: &fastllm_store::UserRecord| {
        serde_json::json!({"id": u.id, "name": u.name, "role": u.role.as_str(),
                           "enabled": u.enabled, "billing": u.billing.as_str(),
                           "balance": u.balance, "quota": u.quota.total,
                           "period": u.quota.period.map(|(p, _)| p.as_str()),
                           "period_quota": u.quota.period.map(|(_, q)| q),
                           "alert_at": u.alert_at, "remark": u.remark,
                           "rpm_limit": u.rpm_limit, "tpm_limit": u.tpm_limit,
                           "member_limit": u.member_limit})
    };
    const APPLY: &str = "send SIGHUP to a running gateway to apply";
    match cmd {
        UserCommand::Create {
            name,
            owner,
            new_owner,
            password_env,
            team,
            balance,
            admin,
        } => {
            let role = if admin {
                fastllm_store::Role::Admin
            } else {
                fastllm_store::Role::User
            };
            let kind = if team {
                fastllm_store::AccountKind::Team
            } else {
                fastllm_store::AccountKind::Personal
            };
            let members = store.members();
            let hashed = if new_owner {
                Some(fastllm_core::password::hash(&read_password(
                    password_env.as_deref(),
                )?)?)
            } else {
                None
            };
            let who = match &hashed {
                Some(h) => fastllm_store::NewOwner::New {
                    username: &owner,
                    display_name: None,
                    password_hash: h,
                },
                None => fastllm_store::NewOwner::Existing(
                    members
                        .identity_by_name(&owner)
                        .await?
                        .with_context(|| {
                            format!("no login `{owner}`; add --new-owner to create it")
                        })?
                        .id,
                ),
            };
            let id = members
                .create_account_with_owner(&name, role, kind, who)
                .await?
                .account_id;
            if let Some(amount) = balance.filter(|a| *a != 0) {
                b.adjust_balance(id, amount).await?;
            }
            let u = b.user(id).await?;
            audit(
                &store,
                "user.create",
                "user",
                Some(id),
                None,
                Some(snap(&u)),
            )
            .await;
            println!(
                "created {} account {id} `{}` with ${}; `{owner}` signs in to it as owner",
                kind.as_str(),
                u.name,
                usd(u.balance)
            );
        }
        UserCommand::List => {
            let users = b.users().await?;
            if users.is_empty() {
                println!("no users");
            }
            for u in users {
                let quota = u.quota.total.map(|q| format!("  quota ${}", usd(q)));
                let period = u.quota.period.map(|(p, q)| {
                    format!(
                        "  {} ${} / ${}",
                        p.as_str(),
                        usd(u.quota.period_spent),
                        usd(q)
                    )
                });
                println!(
                    "{:>4}  {}  [{}, {}{}]  balance ${}  spent ${}{}{}",
                    u.id,
                    u.name,
                    u.role.as_str(),
                    u.billing.as_str(),
                    if u.enabled { "" } else { ", disabled" },
                    usd(u.balance),
                    usd(u.spent),
                    quota.unwrap_or_default(),
                    period.unwrap_or_default(),
                );
            }
        }
        UserCommand::Quota {
            user,
            billing,
            quota,
            period,
            period_quota,
            alert_at,
        } => {
            let id = b.resolve_user(&user).await?;
            let before = b.user(id).await?;
            let billing = billing
                .map(|v| {
                    fastllm_store::BillingMode::from_name(v.trim()).with_context(|| {
                        format!("--billing must be prepaid or postpaid, not `{v}`")
                    })
                })
                .transpose()?;
            let quota = quota
                .map(|v| {
                    if v.trim().eq_ignore_ascii_case("none") {
                        Ok(None)
                    } else {
                        parse_usd(&v).map(Some).map_err(anyhow::Error::msg)
                    }
                })
                .transpose()?;
            let period_quota = match (period.as_deref().map(str::trim), period_quota) {
                (Some(p), _) if p.eq_ignore_ascii_case("none") => Some(None),
                (Some(p), cap) => {
                    let p = fastllm_store::Period::from_name(p).with_context(|| {
                        format!("--period must be day, week, month or none, not `{p}`")
                    })?;
                    let cap = cap
                        .or(before.quota.period.map(|(_, q)| q))
                        .context("--period needs --period-quota")?;
                    Some(Some((p, cap)))
                }
                (None, Some(cap)) => {
                    let (p, _) = before
                        .quota
                        .period
                        .context("--period-quota needs --period: the account has none")?;
                    Some(Some((p, cap)))
                }
                (None, None) => None,
            };
            b.update_account(
                id,
                &fastllm_store::AccountUpdate {
                    billing,
                    quota,
                    period_quota,
                    alert_at,
                    ..Default::default()
                },
            )
            .await?;
            let after = b.user(id).await?;
            audit(
                &store,
                "user.update",
                "user",
                Some(id),
                Some(snap(&before)),
                Some(snap(&after)),
            )
            .await;
            println!("updated account `{}`; {APPLY}", after.name);
        }
        UserCommand::Limits {
            user,
            rpm,
            tpm,
            members,
        } => {
            if rpm.is_none() && tpm.is_none() && members.is_none() {
                anyhow::bail!("give --rpm, --tpm or --members");
            }
            let id = b.resolve_user(&user).await?;
            let before = b.user(id).await?;
            b.update_account(
                id,
                &fastllm_store::AccountUpdate {
                    rpm_limit: rpm.as_deref().map(parse_limit).transpose()?,
                    tpm_limit: tpm.as_deref().map(parse_limit).transpose()?,
                    member_limit: members.as_deref().map(parse_limit).transpose()?,
                    ..Default::default()
                },
            )
            .await?;
            let after = b.user(id).await?;
            audit(
                &store,
                "user.update",
                "user",
                Some(id),
                Some(snap(&before)),
                Some(snap(&after)),
            )
            .await;
            println!("updated account `{}`; {APPLY}", after.name);
        }
        UserCommand::Groups { user, groups } => {
            let id = b.resolve_user(&user).await?;
            let all = store.groups();
            let mut ids = Vec::new();
            for g in &groups {
                ids.push(all.resolve(&GroupRef::parse(g)).await?);
            }
            ids.sort_unstable();
            ids.dedup();
            let before = b.account_groups(id).await?;
            let unbound = b.set_account_groups(id, &ids).await?;
            audit(
                &store,
                "user.update",
                "user",
                Some(id),
                Some(serde_json::json!({ "groups": before })),
                Some(serde_json::json!({ "groups": ids })),
            )
            .await;
            println!("account {id} may use groups {ids:?}; {APPLY}");
            if !unbound.is_empty() {
                println!("groups taken away were unbound from API keys {unbound:?}");
            }
        }
        UserCommand::Topup { user, usd: amount } => {
            let id = b.resolve_user(&user).await?;
            let before = b.user(id).await?;
            let balance = b.adjust_balance(id, amount).await?;
            let after = b.user(id).await?;
            audit(
                &store,
                "user.balance",
                "user",
                Some(id),
                Some(snap(&before)),
                Some(snap(&after)),
            )
            .await;
            println!("user {id} balance is now ${}; {APPLY}", usd(balance));
        }
        UserCommand::Enable { user } => set_user_enabled(&store, &user, true).await?,
        UserCommand::Disable { user } => set_user_enabled(&store, &user, false).await?,
        UserCommand::Delete { user } => {
            let id = b.resolve_user(&user).await?;
            let before = b.user(id).await?;
            b.delete_user(id).await?;
            audit(
                &store,
                "user.delete",
                "user",
                Some(id),
                Some(snap(&before)),
                None,
            )
            .await;
            println!("deleted user {id}; its API keys are no longer billed; {APPLY}");
        }
    }
    Ok(())
}

#[allow(clippy::print_stdout)]
async fn set_user_enabled(store: &Store, user: &str, enabled: bool) -> Result<()> {
    let b = store.billing();
    let id = b.resolve_user(user).await?;
    let before = b.user(id).await?;
    b.set_user_enabled(id, enabled).await?;
    let after = b.user(id).await?;
    let snap = |u: &fastllm_store::UserRecord| serde_json::json!({"id": u.id, "name": u.name, "enabled": u.enabled});
    audit(
        store,
        "user.update",
        "user",
        Some(id),
        Some(snap(&before)),
        Some(snap(&after)),
    )
    .await;
    println!(
        "{} user {id}; send SIGHUP to a running gateway to apply",
        if enabled { "enabled" } else { "disabled" }
    );
    Ok(())
}
