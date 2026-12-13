//! Reads fastllm-protocol source with `syn` and describes every type the way
//! serde puts it on the wire: field names after `rename`, enum
//! representation (internally tagged / untagged), variant tags and payloads.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use anyhow::{Context, Result};
use syn::punctuated::Punctuated;
use syn::{Attribute, Fields, Item, Meta, Token};

/// A named struct field as serialized.
pub(crate) struct Field {
    pub(crate) wire: String,
    pub(crate) ty: syn::Type,
    /// May be absent on the wire (`Option`, `Nullable`, or `#[serde(default)]`).
    pub(crate) optional: bool,
}

pub(crate) enum VariantKind {
    Unit,
    /// `Variant(T)`.
    Newtype(Box<syn::Type>),
    /// `Variant { .. }`; fields are registered as item `Enum::Variant`.
    Struct,
}

pub(crate) struct Variant {
    /// Rust identifier, e.g. `ImageUrl`.
    pub(crate) rust: String,
    /// Tag value on the wire, e.g. `image_url`.
    pub(crate) wire: String,
    /// `#[serde(untagged)]` on the variant: the catch-all branch.
    pub(crate) untagged: bool,
    pub(crate) kind: VariantKind,
}

pub(crate) enum Repr {
    /// `#[serde(tag = "...")]`.
    Internal(String),
    /// `#[serde(untagged)]` on the enum.
    Untagged,
    /// Any other representation (not used by wire types).
    Other,
}

pub(crate) enum RustItem {
    Struct { fields: Vec<Field> },
    OpenEnum { values: BTreeSet<String> },
    Enum { repr: Repr, variants: Vec<Variant> },
}

/// Collects every struct, enum, struct-like enum variant (`Enum::Variant`)
/// and `open_enum!` under `dir`, keyed by name.
pub(crate) fn collect_items(dir: &Path) -> Result<BTreeMap<String, RustItem>> {
    let mut out = BTreeMap::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for entry in std::fs::read_dir(&d).with_context(|| format!("reading {}", d.display()))? {
            let path = entry?.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|e| e == "rs") {
                let src = std::fs::read_to_string(&path)?;
                let file =
                    syn::parse_file(&src).with_context(|| format!("parsing {}", path.display()))?;
                for item in file.items {
                    collect_item(&item, &mut out);
                }
            }
        }
    }
    Ok(out)
}

fn collect_item(item: &Item, out: &mut BTreeMap<String, RustItem>) {
    match item {
        Item::Struct(s) => {
            if let Fields::Named(named) = &s.fields {
                let rename_all = serde_value(&s.attrs, "rename_all");
                let fields = wire_fields(named.named.iter(), rename_all.as_deref());
                out.insert(s.ident.to_string(), RustItem::Struct { fields });
            }
        }
        Item::Enum(e) => {
            let args = serde_args(&e.attrs);
            let repr = if let Some(tag) = find_value(&args, "tag") {
                Repr::Internal(tag)
            } else if args.iter().any(|a| a == "untagged") {
                Repr::Untagged
            } else {
                Repr::Other
            };
            let rename_all = find_value(&args, "rename_all");
            let mut variants = Vec::new();
            for v in &e.variants {
                let vargs = serde_args(&v.attrs);
                let rust = v.ident.to_string();
                let wire = find_value(&vargs, "rename")
                    .unwrap_or_else(|| apply_case(&rust, rename_all.as_deref(), true));
                let kind = match &v.fields {
                    Fields::Unnamed(u) if u.unnamed.len() == 1 => {
                        VariantKind::Newtype(Box::new(u.unnamed[0].ty.clone()))
                    }
                    Fields::Named(named) => {
                        // An enum's `rename_all` renames variants, not their
                        // fields, so only per-field renames apply here.
                        let fields = wire_fields(named.named.iter(), None);
                        out.insert(format!("{}::{rust}", e.ident), RustItem::Struct { fields });
                        VariantKind::Struct
                    }
                    _ => VariantKind::Unit,
                };
                variants.push(Variant {
                    rust,
                    wire,
                    untagged: vargs.iter().any(|a| a == "untagged"),
                    kind,
                });
            }
            out.insert(e.ident.to_string(), RustItem::Enum { repr, variants });
        }
        Item::Macro(m) if m.mac.path.is_ident("open_enum") => {
            if let Some((name, values)) = parse_open_enum(&m.mac.tokens) {
                out.insert(name, RustItem::OpenEnum { values });
            }
        }
        Item::Mod(m) => {
            for i in m.content.iter().flat_map(|(_, items)| items) {
                collect_item(i, out);
            }
        }
        _ => {}
    }
}

fn wire_fields<'a>(
    fields: impl Iterator<Item = &'a syn::Field>,
    rename_all: Option<&str>,
) -> Vec<Field> {
    let mut out = Vec::new();
    for f in fields {
        let args = serde_args(&f.attrs);
        if args.iter().any(|a| a == "flatten" || a == "skip") {
            continue;
        }
        let Some(ident) = &f.ident else { continue };
        let raw = ident.to_string();
        let raw = raw.trim_start_matches("r#");
        let wire =
            find_value(&args, "rename").unwrap_or_else(|| apply_case(raw, rename_all, false));
        let optional = args
            .iter()
            .any(|a| a == "default" || a.starts_with("default="))
            || is_wrapper(&f.ty, &["Option", "Nullable"]);
        out.push(Field {
            wire,
            ty: f.ty.clone(),
            optional,
        });
    }
    out
}

fn is_wrapper(ty: &syn::Type, names: &[&str]) -> bool {
    let syn::Type::Path(tp) = ty else {
        return false;
    };
    tp.path
        .segments
        .last()
        .is_some_and(|s| names.iter().any(|n| s.ident == n))
}

/// Flattens `#[serde(a, b = "x")]` into `["a", "b=x"]`.
fn serde_args(attrs: &[Attribute]) -> Vec<String> {
    let mut out = Vec::new();
    for a in attrs.iter().filter(|a| a.path().is_ident("serde")) {
        let Ok(list) = a.parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated) else {
            continue;
        };
        for meta in list {
            match meta {
                Meta::Path(p) => {
                    if let Some(id) = p.get_ident() {
                        out.push(id.to_string());
                    }
                }
                Meta::NameValue(nv) => {
                    if let (Some(id), syn::Expr::Lit(lit)) = (nv.path.get_ident(), &nv.value)
                        && let syn::Lit::Str(s) = &lit.lit
                    {
                        out.push(format!("{id}={}", s.value()));
                    }
                }
                Meta::List(_) => {}
            }
        }
    }
    out
}

fn find_value(args: &[String], key: &str) -> Option<String> {
    let prefix = format!("{key}=");
    args.iter()
        .find_map(|a| a.strip_prefix(&prefix).map(str::to_owned))
}

fn serde_value(attrs: &[Attribute], key: &str) -> Option<String> {
    find_value(&serde_args(attrs), key)
}

/// Applies a serde `rename_all` rule. `pascal` is true for variant names
/// (`ImageUrl`), false for field names (`image_url`).
fn apply_case(name: &str, rule: Option<&str>, pascal: bool) -> String {
    let words: Vec<String> = if pascal {
        let mut words = Vec::new();
        let mut cur = String::new();
        for c in name.chars() {
            if c.is_uppercase() && !cur.is_empty() {
                words.push(std::mem::take(&mut cur));
            }
            cur.extend(c.to_lowercase());
        }
        if !cur.is_empty() {
            words.push(cur);
        }
        words
    } else {
        name.split('_').map(str::to_owned).collect()
    };
    match rule {
        Some("snake_case") => words.join("_"),
        Some("lowercase") => words.concat(),
        Some("camelCase") => words
            .iter()
            .enumerate()
            .map(|(i, w)| if i == 0 { w.clone() } else { capitalize(w) })
            .collect(),
        _ => name.to_owned(),
    }
}

fn capitalize(w: &str) -> String {
    let mut c = w.chars();
    c.next()
        .map(|f| f.to_uppercase().chain(c).collect())
        .unwrap_or_default()
}

/// Parses `[attrs] vis enum Name { [attrs] Variant = "value", ... }`.
fn parse_open_enum(tokens: &proc_macro2::TokenStream) -> Option<(String, BTreeSet<String>)> {
    use proc_macro2::TokenTree;
    let mut iter = tokens.clone().into_iter();
    let mut name = None;
    while let Some(tt) = iter.next() {
        if let TokenTree::Ident(id) = &tt
            && id == "enum"
            && let Some(TokenTree::Ident(n)) = iter.next()
        {
            name = Some(n.to_string());
            break;
        }
    }
    let name = name?;
    let body = iter.find_map(|tt| match tt {
        TokenTree::Group(g) if g.delimiter() == proc_macro2::Delimiter::Brace => Some(g.stream()),
        _ => None,
    })?;
    let mut values = BTreeSet::new();
    for tt in body {
        if let TokenTree::Literal(lit) = tt {
            let s = lit.to_string();
            if let Some(v) = s.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
                values.insert(v.to_owned());
            }
        }
    }
    Some((name, values))
}
