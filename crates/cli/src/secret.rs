//! The master key file next to the database, and moving files left by old versions.

use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use fastllm_store::SecretKey;

/// The master key for `database`: `FASTLLM_SECRET_KEY` when set, else the
/// key file next to the database (`<database>.key`), created with a new
/// random key on first use.
///
/// A key file is only ever created for a database that does not exist
/// yet. An existing database without its key file is refused: a new key
/// could not decrypt the upstream keys already stored in it.
pub(crate) fn secret_key(database: &std::path::Path) -> Result<SecretKey> {
    // SQLite creates the database file but not its directory; create it
    // here, which every command does before opening the database.
    if let Some(dir) = database.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    if let Ok(encoded) = std::env::var("FASTLLM_SECRET_KEY") {
        return SecretKey::from_base64(&encoded).context("FASTLLM_SECRET_KEY is invalid");
    }
    let path = key_file(database);
    match std::fs::read_to_string(&path) {
        Ok(encoded) => {
            return SecretKey::from_base64(&encoded)
                .with_context(|| format!("{} does not hold a valid key", path.display()));
        }
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            return Err(e).with_context(|| format!("reading {}", path.display()));
        }
        Err(_) => {}
    }
    if database.exists() {
        bail!(
            "{} exists but its key file {} is missing; set FASTLLM_SECRET_KEY to the key it \
             was created with",
            database.display(),
            path.display()
        );
    }
    let (key, encoded) = SecretKey::generate().context("generating a master key")?;
    write_key_file(&path, &encoded)?;
    eprintln!(
        "created master key {}; keep it with the database: it decrypts the upstream keys",
        path.display()
    );
    Ok(key)
}

/// Earlier versions kept `fastllm.db` (and its `-wal`, `-shm`, `.key` and
/// `.admin` files) in the working directory. When those exist and the
/// default database `db` does not, they are moved next to `db`, so an
/// upgrade keeps its upstreams, API keys and secret key. Nothing is moved when the
/// new location already has a database.
pub(crate) fn move_legacy_files(db: &std::path::Path) -> Result<()> {
    let old = std::path::Path::new("fastllm.db");
    if !old.exists() || db.exists() || db == old {
        return Ok(());
    }
    if let Some(dir) = db.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    for suffix in ["", "-wal", "-shm", ".key", ".admin"] {
        let from = sibling(old, suffix);
        if from.exists() {
            let to = sibling(db, suffix);
            std::fs::rename(&from, &to)
                .with_context(|| format!("moving {} to {}", from.display(), to.display()))?;
        }
    }
    eprintln!(
        "moved fastllm.db and its files into {}",
        db.parent().unwrap_or(db).display()
    );
    Ok(())
}

/// `<database>.key`.
fn key_file(database: &std::path::Path) -> PathBuf {
    sibling(database, ".key")
}

/// `database` with `suffix` appended to its file name.
fn sibling(database: &std::path::Path, suffix: &str) -> PathBuf {
    let mut name = database.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

/// Writes a new key file readable by its owner only. Fails if one appeared
/// meanwhile, so two first runs cannot end up with different keys.
fn write_key_file(path: &std::path::Path, encoded: &str) -> Result<()> {
    use std::io::Write as _;
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600);
    }
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    let mut f = opts
        .open(path)
        .with_context(|| format!("creating {}", path.display()))?;
    writeln!(f, "{encoded}").with_context(|| format!("writing {}", path.display()))
}
