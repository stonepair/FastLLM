//! fastllm gateway binary.
//!
//! ```text
//! fastllm serve                      run the gateway
//! fastllm keygen                     print a new FASTLLM_SECRET_KEY
//! fastllm upstream add ...            create or replace an upstream
//! fastllm upstream list               list upstreams (keys shown as hints)
//! fastllm upstream enable|disable C   toggle an upstream (C: id, uid or name)
//! fastllm upstream remove C           delete an upstream
//! fastllm api-key create NAME --group G --user U  create a client API key billed to U
//! fastllm api-key list               list API keys (hints only)
//! fastllm api-key enable|disable ID  toggle an API key
//! fastllm api-key delete ID          delete an API key
//! fastllm api-key scope ID --group G change the groups an API key may use
//! fastllm group create NAME          create an upstream group
//! fastllm group list                 list groups, members and API keys
//! fastllm group add|remove G C       put an upstream in or out of a group
//! fastllm group rename G NAME        rename a group
//! fastllm group delete G [--force]   delete a group
//! fastllm audit [--limit N]          show recent admin actions
//! fastllm init-admin NAME            create the first owner (password on stdin)
//! fastllm admin create NAME [--role R]  create a console member (password on stdin)
//! fastllm admin list|password|role|enable|disable|delete
//! fastllm user create NAME [--balance USD]   create a paying user
//! fastllm user list | topup U USD | quota U [--billing ..] [--period ..] | enable|disable U | delete U
//! fastllm user groups U --group G... set the groups an account's API keys may use
//! fastllm api-key owner ID --user U [--limit USD]  bill an API key to another account
//! fastllm price set MODEL [--tier T] [--above N] --input USD ...   edit one row
//! fastllm price remove MODEL --tier T | --above N   drop a tier
//! fastllm price show MODEL | list [PREFIX] | delete MODEL
//! fastllm price import FILE          load litellm's price JSON
//! fastllm login --server URL         save a personal access token for `remote`
//! fastllm remote whoami|api-key ...|logs   use a gateway's admin API from anywhere
//! fastllm logout                     forget the saved token
//! ```
//!
//! Without a runtime URL, upstreams and API keys are stored in SQLite at
//! `FASTLLM_DATABASE` (default `data/fastllm.db`; `FASTLLM_DATA_DIR`
//! changes the directory). Upstream keys are encrypted with the master
//! key: `FASTLLM_SECRET_KEY` when set, else `<database>.key`, created on
//! first use. Set FASTLLM_DATABASE_URL to use PostgreSQL or MySQL for serve,
//! and supply the master key using FASTLLM_SECRET_KEY.
//! Changes made from the command line take effect when the gateway
//! receives `SIGHUP` or is restarted; the admin API applies them at once.

use std::path::{Path, PathBuf};

use anyhow::{Result, ensure};
use clap::{Parser, Subcommand};
use fastllm_store::{NetworkStore, SecretKey, Store};
use tracing_subscriber::EnvFilter;

use crate::commands::admin::{AdminCommand, admin, init_admin};
use crate::commands::api_key::{ApiKeyCommand, api_key};
use crate::commands::audit::audit_log;
use crate::commands::group::{GroupCommand, group};
use crate::commands::price::{PriceCommand, price};
use crate::commands::settings::{SettingsCommand, settings_cmd};
use crate::commands::upstream::{UpstreamCommand, upstream};
use crate::commands::user::{UserCommand, user};
use crate::secret::move_legacy_files;
use crate::serve::serve;

mod commands;
mod log_delivery;
mod remote;
mod secret;
mod serve;
mod util;

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

#[derive(Parser)]
#[command(name = "fastllm", version, about = "High-performance LLM API gateway")]
struct Cli {
    /// SQLite database file. Its master key is kept next to it
    /// (`<database>.key`). Defaults to
    /// `fastllm.db` in `FASTLLM_DATA_DIR`, itself `data` by default.
    #[arg(long, global = true, env = "FASTLLM_DATABASE")]
    database: Option<PathBuf>,
    /// PostgreSQL or MySQL runtime URL for the gateway.
    #[arg(
        long,
        global = true,
        env = "FASTLLM_DATABASE_URL",
        hide_env_values = true,
        conflicts_with = "database"
    )]
    database_url: Option<String>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Run the gateway.
    Serve,
    /// Initialize or upgrade a PostgreSQL or MySQL schema.
    MigrateDb {
        /// Direct URL of an existing PostgreSQL or MySQL database.
        #[arg(long, env = "FASTLLM_MIGRATION_DATABASE_URL", hide_env_values = true)]
        url: String,
    },
    /// Create the first console owner if the platform has no members.
    InitAdmin {
        username: String,
        /// Read the password from this environment variable instead of stdin.
        #[arg(long)]
        password_env: Option<String>,
    },
    /// Copy and verify historical request logs in weekly tables while the gateway is stopped.
    BackfillRequestLogs {
        /// Activate weekly storage after verifying the copy. Restart the gateway afterward.
        #[arg(long)]
        activate: bool,
    },
    /// Permanently clear the legacy request log copy after verifying weekly storage.
    ReclaimLegacyRequestLogs,
    /// Deliver queued request logs to the dedicated database in FASTLLM_LOG_DATABASES.
    DeliverRequestLogs,
    /// Inspect or retry pending request log delivery on the business database.
    #[command(subcommand)]
    RequestLogOutbox(log_delivery::OutboxCommand),
    /// Copy and verify retained request logs in the dedicated database while stopped.
    MigrateRequestLogs,
    /// Activate the verified independent log database with all gateways stopped.
    CutoverRequestLogs,
    /// Show or change the shared capacity of the request log outbox.
    RequestLogCapacity {
        /// Maximum number of queued and reserved event slots.
        #[arg(long)]
        limit: Option<i64>,
    },
    /// Print a new random master key for FASTLLM_SECRET_KEY.
    Keygen,
    /// Manage upstreams.
    #[command(subcommand)]
    Upstream(UpstreamCommand),
    /// Manage client API keys for the relay endpoints.
    #[command(subcommand)]
    ApiKey(ApiKeyCommand),
    /// Manage upstream groups, which limit what an API key may use.
    #[command(subcommand)]
    Group(GroupCommand),
    /// Manage users, who own API keys and pay for their requests.
    #[command(subcommand)]
    User(UserCommand),
    /// Manage the platform's console members (who sign in to the web UI).
    #[command(subcommand)]
    Admin(AdminCommand),
    /// Manage model prices.
    #[command(subcommand)]
    Price(PriceCommand),
    /// Show or change the platform's settings: signup, built-in prices,
    /// retention, time zone, billing reservations.
    #[command(subcommand)]
    Settings(SettingsCommand),
    /// Save a personal access token to use a gateway's admin API from
    /// this machine (`fastllm remote ...`). The token is read from stdin
    /// or `--token-env`; make one in the console under your name.
    Login {
        /// The gateway, e.g. https://gw.example.com
        #[arg(long, env = "FASTLLM_SERVER")]
        server: String,
        /// Read the token from this environment variable.
        #[arg(long)]
        token_env: Option<String>,
    },
    /// Forget the saved token.
    Logout,
    /// Use a gateway's admin API with your saved token, as you.
    #[command(subcommand)]
    Remote(remote::RemoteCommand),
    /// Show recent administrative actions, newest first.
    Audit {
        /// How many entries to show.
        #[arg(long, default_value_t = 20)]
        limit: u32,
        /// Only entries about this kind of object: api_key, group, upstream
        /// or session.
        #[arg(long = "type")]
        object_type: Option<String>,
    },
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .with_writer(std::io::stderr)
        .init();
    let cli = Cli::parse();
    let database = || -> Result<PathBuf> {
        ensure!(
            cli.database_url.is_none(),
            "this local command uses SQLite. For a network database, use the gateway's admin API or console"
        );
        sqlite_database(cli.database.as_deref())
    };
    match cli.command {
        Command::Keygen => {
            let (_, encoded) = SecretKey::generate()?;
            #[allow(clippy::print_stdout)]
            {
                println!("{encoded}");
            }
            Ok(())
        }
        Command::MigrateDb { url } => {
            NetworkStore::migrate(&url).await?;
            tracing::info!("database schema is up to date");
            Ok(())
        }
        Command::InitAdmin {
            username,
            password_env,
        } => {
            init_admin(
                cli.database.as_deref(),
                cli.database_url.as_deref(),
                &username,
                password_env.as_deref(),
            )
            .await
        }
        Command::BackfillRequestLogs { activate } => {
            let logs =
                open_log_database(cli.database.as_deref(), cli.database_url.as_deref()).await?;
            if activate {
                let rows = Box::pin(logs.activate_weekly_segments()).await?;
                tracing::info!(rows, "activated weekly request log storage");
            } else {
                let rows = logs.backfill_weekly_segments().await?;
                tracing::info!(rows, "verified weekly request log backfill");
            }
            Ok(())
        }
        Command::ReclaimLegacyRequestLogs => {
            let logs =
                open_log_database(cli.database.as_deref(), cli.database_url.as_deref()).await?;
            logs.reclaim_legacy_rows().await?;
            tracing::info!("reclaimed the legacy request log copy");
            Ok(())
        }
        Command::DeliverRequestLogs => {
            log_delivery::run(cli.database.as_deref(), cli.database_url.as_deref()).await
        }
        Command::RequestLogOutbox(command) => {
            log_delivery::operate(
                cli.database.as_deref(),
                cli.database_url.as_deref(),
                command,
            )
            .await
        }
        Command::MigrateRequestLogs | Command::CutoverRequestLogs => {
            let url = log_delivery::target_url()?
                .ok_or_else(|| anyhow::anyhow!("set FASTLLM_LOG_DATABASES=logs=<database URL>"))?;
            let source =
                open_log_database(cli.database.as_deref(), cli.database_url.as_deref()).await?;
            let destination = log_delivery::OpenLogDestination::open(&url).await?;
            match (
                &destination.target,
                matches!(cli.command, Command::CutoverRequestLogs),
            ) {
                (fastllm_store::LogDestination::Sql(target), true) => {
                    Box::pin(source.cut_over_history_to(target)).await?;
                    tracing::info!("activated the independent request log database");
                }
                (fastllm_store::LogDestination::Sql(target), false) => {
                    let copied = Box::pin(source.copy_history_to(target)).await?;
                    tracing::info!(
                        detail_rows = copied.detail_rows,
                        hourly_buckets = copied.hourly_buckets,
                        recovery_records = copied.recovery_records,
                        "verified historical request logs in the dedicated database"
                    );
                }
                (fastllm_store::LogDestination::ClickHouse(target), true) => {
                    Box::pin(source.cut_over_to_clickhouse(target)).await?;
                    tracing::info!("activated ClickHouse request log storage");
                }
                (fastllm_store::LogDestination::ClickHouse(target), false) => {
                    let detail_rows = Box::pin(source.copy_history_to_clickhouse(target)).await?;
                    tracing::info!(
                        detail_rows,
                        "verified historical request logs in ClickHouse"
                    );
                }
            }
            destination.close().await;
            Ok(())
        }
        Command::RequestLogCapacity { limit } => {
            let queue = open_log_database(cli.database.as_deref(), cli.database_url.as_deref())
                .await?
                .outbox();
            if let Some(limit) = limit {
                queue.set_capacity(limit).await?;
            }
            let capacity = queue.capacity().await?;
            #[allow(clippy::print_stdout)]
            {
                println!(
                    "{} / {} slots used",
                    capacity.slots_used, capacity.slot_limit
                );
            }
            Ok(())
        }
        Command::Serve => serve(cli.database.as_deref(), cli.database_url.as_deref()).await,
        Command::Upstream(cmd) => upstream(database()?, cmd).await,
        Command::ApiKey(cmd) => api_key(database()?, cmd).await,
        Command::Group(cmd) => group(database()?, cmd).await,
        Command::Audit { limit, object_type } => audit_log(database()?, limit, object_type).await,
        Command::User(cmd) => user(database()?, cmd).await,
        Command::Admin(cmd) => admin(database()?, cmd).await,
        Command::Price(cmd) => price(database()?, cmd).await,
        Command::Settings(cmd) => settings_cmd(database()?, cmd).await,
        Command::Login { server, token_env } => remote::login(&server, token_env.as_deref()).await,
        Command::Logout => remote::logout(),
        Command::Remote(cmd) => remote::run(cmd).await,
    }
}

async fn open_log_database(
    path: Option<&Path>,
    url: Option<&str>,
) -> Result<fastllm_store::RequestLogs> {
    if let Some(url) = url {
        return Ok(NetworkStore::open(url).await?.request_logs());
    }
    let path = sqlite_database(path)?;
    ensure!(
        path.is_file(),
        "SQLite database does not exist: {}",
        path.display()
    );
    Ok(Store::open(&path, secret::secret_key(&path)?)
        .await?
        .request_logs())
}

fn sqlite_database(explicit: Option<&Path>) -> Result<PathBuf> {
    if let Some(path) = explicit {
        return Ok(path.to_path_buf());
    }
    let db = fastllm_server::default_database(std::env::var("FASTLLM_DATA_DIR").ok().as_deref());
    move_legacy_files(&db)?;
    Ok(db)
}
