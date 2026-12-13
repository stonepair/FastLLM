//! The command line against a running gateway, over its admin API, with a
//! personal access token: `fastllm login`, then `fastllm remote ...`.
//!
//! Unlike the other commands, which open the database on the server,
//! these work from any machine, act as the member the token belongs to,
//! and are audited under their name (source `cli`).
//!
//! The server and token are kept in `$XDG_CONFIG_HOME/fastllm/credentials`
//! (`~/.config/fastllm/credentials`), readable by the user only.
//! `FASTLLM_SERVER` and `FASTLLM_ACCESS_TOKEN` override it, for CI.

use std::io::{BufRead, IsTerminal};
use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use clap::Subcommand;
use serde_json::{Value, json};

#[derive(Subcommand)]
pub(crate) enum RemoteCommand {
    /// Show who the saved token signs in as, and what it may do.
    Whoami,
    /// Client API keys (for `/v1`) of your account, or every API key on
    /// the platform.
    #[command(subcommand)]
    ApiKey(RemoteApiKey),
    /// Recent requests you may see, newest first.
    Logs {
        /// How many.
        #[arg(long, default_value_t = 20)]
        limit: u32,
        /// Only this model.
        #[arg(long)]
        model: Option<String>,
        /// Only failed requests.
        #[arg(long)]
        failed: bool,
    },
}

#[derive(Subcommand)]
pub(crate) enum RemoteApiKey {
    /// List API keys.
    List,
    /// Create an API key and print it. It can be copied again from the console.
    Create {
        name: String,
        /// Group id the API key may use; repeat for several.
        #[arg(long = "group", required = true)]
        groups: Vec<i64>,
        /// Lifetime in days; never expires if omitted.
        #[arg(long)]
        days: Option<u32>,
    },
    /// Delete an API key.
    Delete { id: i64 },
}

/// Where the saved credentials live.
fn credentials_path() -> Result<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .context("cannot find a config directory: set HOME or XDG_CONFIG_HOME")?;
    Ok(base.join("fastllm").join("credentials"))
}

/// A server and the token to call it with.
struct Credentials {
    server: String,
    token: String,
}

fn load() -> Result<Credentials> {
    if let (Ok(server), Ok(token)) = (
        std::env::var("FASTLLM_SERVER"),
        std::env::var("FASTLLM_ACCESS_TOKEN"),
    ) {
        return Ok(Credentials { server, token });
    }
    let path = credentials_path()?;
    let text = std::fs::read_to_string(&path).with_context(|| {
        format!(
            "not signed in: run `fastllm login --server <url>` (no {})",
            path.display()
        )
    })?;
    let v: Value = serde_json::from_str(&text)
        .with_context(|| format!("{} is not valid; run `fastllm login` again", path.display()))?;
    match (v["server"].as_str(), v["token"].as_str()) {
        (Some(s), Some(t)) => Ok(Credentials {
            server: s.to_owned(),
            token: t.to_owned(),
        }),
        _ => bail!(
            "{} is incomplete; run `fastllm login` again",
            path.display()
        ),
    }
}

fn save(c: &Credentials) -> Result<PathBuf> {
    let path = credentials_path()?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    let text = serde_json::to_string_pretty(&json!({"server": c.server, "token": c.token}))?;
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    use std::io::Write;
    let mut f = opts
        .open(&path)
        .with_context(|| format!("writing {}", path.display()))?;
    f.write_all(text.as_bytes())?;
    // An existing file keeps its mode on open; tighten it too.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(path)
}

/// `https://gw.example.com/` -> `https://gw.example.com`; refuses
/// anything but http(s).
fn normalize_server(s: &str) -> Result<String> {
    let s = s.trim().trim_end_matches('/');
    if !(s.starts_with("https://") || s.starts_with("http://")) {
        bail!("--server must start with https:// or http://, e.g. https://gw.example.com");
    }
    Ok(s.to_owned())
}

/// Calls the admin API; the error message is the server's when it gives one.
async fn call(
    c: &Credentials,
    method: reqwest::Method,
    path: &str,
    body: Option<Value>,
) -> Result<Value> {
    let client = reqwest::Client::builder()
        .user_agent(concat!("fastllm-cli/", env!("CARGO_PKG_VERSION")))
        .build()?;
    let mut r = client
        .request(method, format!("{}/api/admin{path}", c.server))
        .bearer_auth(&c.token)
        .header("x-fastllm-client", "cli");
    if let Some(b) = body {
        r = r.json(&b);
    }
    let res = r
        .send()
        .await
        .with_context(|| format!("cannot reach {}", c.server))?;
    let status = res.status();
    let v: Value = res.json().await.unwrap_or(Value::Null);
    if status.is_success() {
        return Ok(v);
    }
    let msg = v["error"]["message"]
        .as_str()
        .map_or_else(|| status.to_string(), str::to_owned);
    if v["error"]["code"] == "bad_token" {
        bail!(
            "{msg}: the token is unknown, expired or its owner disabled; run `fastllm login` again"
        );
    }
    bail!("{msg}")
}

/// Reads a token from `env` or stdin, without echoing it on a terminal
/// where possible.
fn read_token(env: Option<&str>) -> Result<String> {
    let raw = match env {
        Some(var) => std::env::var(var).with_context(|| format!("{var} is not set"))?,
        None => {
            if std::io::stdin().is_terminal() {
                eprintln!(
                    "paste a personal access token (console: your name > Access tokens), then Enter:"
                );
            }
            let mut line = String::new();
            std::io::stdin().lock().read_line(&mut line)?;
            line
        }
    };
    let t = raw.trim().to_owned();
    if !t.starts_with(fastllm_store::PAT_PREFIX) {
        bail!(
            "that is not a personal access token (they start with {}); client API keys (sk-fastllm-) \
             call /v1, not the admin API",
            fastllm_store::PAT_PREFIX
        );
    }
    Ok(t)
}

/// `fastllm login`.
#[allow(clippy::print_stdout)]
pub(crate) async fn login(server: &str, token_env: Option<&str>) -> Result<()> {
    let c = Credentials {
        server: normalize_server(server)?,
        token: read_token(token_env)?,
    };
    let me = call(&c, reqwest::Method::GET, "/me", None).await?;
    let path = save(&c)?;
    println!(
        "signed in to {} as {}; saved to {}",
        c.server,
        who(&me),
        path.display()
    );
    Ok(())
}

/// `fastllm logout`: forgets the saved token. It stays valid until
/// deleted in the console.
#[allow(clippy::print_stdout)]
pub(crate) fn logout() -> Result<()> {
    let path = credentials_path()?;
    match std::fs::remove_file(&path) {
        Ok(()) => println!(
            "forgot the token in {}; delete it in the console to revoke it",
            path.display()
        ),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => println!("not signed in"),
        Err(e) => return Err(e).with_context(|| format!("removing {}", path.display())),
    }
    Ok(())
}

fn who(me: &Value) -> String {
    let m = &me["member"];
    let name = m["display_name"]
        .as_str()
        .or_else(|| m["username"].as_str())
        .unwrap_or("?");
    match me["current"]["account_name"].as_str() {
        Some(account) => format!(
            "{name} ({} at {account})",
            me["current"]["role"].as_str().unwrap_or("?")
        ),
        None => format!(
            "{name} ({}, platform)",
            me["platform_role"].as_str().unwrap_or("?")
        ),
    }
}

fn usd(micro: i64) -> String {
    format!("${:.4}", micro as f64 / 1_000_000.0)
}

/// `fastllm remote ...`.
#[allow(clippy::print_stdout)]
pub(crate) async fn run(cmd: RemoteCommand) -> Result<()> {
    use reqwest::Method as M;
    let c = load()?;
    let me = call(&c, M::GET, "/me", None).await?;
    // Customer members use the portal's routes, the platform the admin ones.
    let portal = !me["current"].is_null();
    match cmd {
        RemoteCommand::Whoami => {
            println!("{} on {}", who(&me), c.server);
        }
        RemoteCommand::ApiKey(RemoteApiKey::List) => {
            let path = if portal {
                "/portal/api-keys"
            } else {
                "/api-keys"
            };
            let list = call(&c, M::GET, path, None).await?;
            for t in list.as_array().into_iter().flatten() {
                println!(
                    "{:>5}  {:<24} {}  {}  spent {}",
                    t["id"],
                    t["name"].as_str().unwrap_or(""),
                    t["hint"].as_str().unwrap_or(""),
                    if t["enabled"] == true { "on " } else { "off" },
                    usd(t["spent"].as_i64().unwrap_or(0))
                );
            }
        }
        RemoteCommand::ApiKey(RemoteApiKey::Create { name, groups, days }) => {
            let now = fastllm_core::clock::unix_secs();
            let expires_at = days.map(|d| now + i64::from(d) * 86_400);
            let path = if portal {
                "/portal/api-keys"
            } else {
                "/api-keys"
            };
            let made = call(
                &c,
                M::POST,
                path,
                Some(json!({"name": name, "groups": groups, "expires_at": expires_at})),
            )
            .await?;
            // The secret alone on stdout, so `$(fastllm remote api-key create ...)`
            // captures exactly it.
            println!("{}", made["secret"].as_str().unwrap_or(""));
            eprintln!(
                "created API key {} `{}`. It can be copied again from the console.",
                made["api_key"]["id"], name
            );
        }
        RemoteCommand::ApiKey(RemoteApiKey::Delete { id }) => {
            let path = if portal {
                format!("/portal/api-keys/{id}")
            } else {
                format!("/api-keys/{id}")
            };
            call(&c, M::DELETE, &path, None).await?;
            println!("deleted API key {id}");
        }
        RemoteCommand::Logs {
            limit,
            model,
            failed,
        } => {
            let mut q = format!("limit={limit}");
            if let Some(m) = model {
                q.push_str(&format!("&model={m}"));
            }
            if failed {
                q.push_str("&outcome=failed");
            }
            let path = if portal { "/portal/logs" } else { "/logs" };
            let rows = call(&c, M::GET, &format!("{path}?{q}"), None).await?;
            for r in rows.as_array().into_iter().flatten() {
                let tokens = [
                    "input_tokens",
                    "output_tokens",
                    "cache_read_tokens",
                    "cache_write_tokens",
                ]
                .iter()
                .map(|k| r[*k].as_u64().unwrap_or(0))
                .sum::<u64>();
                println!(
                    "{:>8}  {:<28} {}  {:>8} tok  {}",
                    r["id"],
                    r["model"].as_str().unwrap_or(""),
                    r["status"],
                    tokens,
                    r["cost"].as_i64().map_or_else(|| "-".to_owned(), usd)
                );
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn servers_are_normalized() {
        assert_eq!(
            normalize_server(" https://gw.example.com/ ").unwrap(),
            "https://gw.example.com"
        );
        assert!(normalize_server("gw.example.com").is_err());
        assert!(normalize_server("ftp://x").is_err());
    }
}
