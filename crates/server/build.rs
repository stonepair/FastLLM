//! Embeds the web UI in the binary.
//!
//! Writes `$OUT_DIR/ui_assets.rs`: a sorted table of every file under
//! `web/dist`, each pulled in with `include_bytes!`. When the UI has not
//! been built, the table holds a single page explaining how to build it, so
//! `cargo build` never needs Node.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

const PLACEHOLDER: &str = r#"<!doctype html>
<html lang="en">
<head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1">
<title>fastllm</title>
<style>body{font:16px/1.5 system-ui,sans-serif;max-width:40rem;margin:4rem auto;padding:0 1rem;color:#222;background:#fff}
code,pre{background:#f2f2f2;border-radius:4px;padding:.1rem .3rem}pre{padding:.75rem}
@media (prefers-color-scheme:dark){body{color:#ddd;background:#111}code,pre{background:#222}}</style></head>
<body><h1>fastllm</h1>
<p>The gateway is running, but this binary was built without its web UI.</p>
<p>Build the UI, then the gateway again:</p>
<pre>cd web && pnpm install && pnpm build
cargo build</pre>
</body></html>
"#;

fn main() {
    let manifest = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap_or_default());
    let out = PathBuf::from(std::env::var_os("OUT_DIR").unwrap_or_default());
    let web = manifest.join("../../web");
    let dist = web.join("dist");

    println!("cargo:rerun-if-changed=build.rs");
    // Watch `dist` once it exists; before that, watch `web` so the first
    // UI build triggers a rebuild.
    let watched = if dist.exists() { &dist } else { &web };
    println!("cargo:rerun-if-changed={}", watched.display());

    let mut files = Vec::new();
    let built = dist.join("index.html").is_file();
    if built {
        collect(&dist, &dist, &mut files);
    } else {
        let page = out.join("ui-placeholder.html");
        if let Err(e) = std::fs::write(&page, PLACEHOLDER) {
            panic!("write {}: {e}", page.display());
        }
        files.push(("index.html".to_owned(), page));
    }
    files.sort();

    let mut table = format!("pub(crate) const UI_BUILT: bool = {built};\n\n");
    table.push_str("pub(crate) static ASSETS: &[(&str, &[u8])] = &[\n");
    for (name, path) in files {
        let _ = writeln!(
            table,
            "    ({name:?}, include_bytes!({:?})),",
            path.display().to_string()
        );
    }
    table.push_str("];\n");
    let target = out.join("ui_assets.rs");
    if let Err(e) = std::fs::write(&target, table) {
        panic!("write {}: {e}", target.display());
    }
}

/// Collects `(url path relative to root, file path)` for every file below
/// `dir`, using `/` separators on every platform.
fn collect(root: &Path, dir: &Path, files: &mut Vec<(String, PathBuf)>) {
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(e) => panic!("read {}: {e}", dir.display()),
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect(root, &path, files);
        } else if let Ok(rel) = path.strip_prefix(root) {
            let name = rel
                .components()
                .map(|c| c.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("/");
            files.push((name, path));
        }
    }
}
