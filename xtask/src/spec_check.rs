//! `cargo xtask check-specs`: walks the official spec and the hand-written
//! wire types together, starting from each endpoint's request and response
//! schemas, and reports every place where they disagree.
//!
//! The walk is driven by the spec, so coverage is complete by construction:
//! every property and every union branch reachable from an entry point is
//! visited. At each spec node the Rust side must have made a decision:
//!
//! - **typed**: a struct field / enum variant models it, and the walk
//!   recurses into its type;
//! - **passthrough** (listed in the suite's `passthrough` table): it is
//!   deliberately left to `extra` or an `Other(Value)` branch and the walk
//!   stops there;
//! - otherwise it is an **undecided** spec node and is reported.
//!
//! The reverse direction is checked too: a Rust variant that the spec does
//! not define at a given union is an error unless the union is listed in
//! `supersets` (the type is deliberately more lenient than the spec).
//!
//! Errors (non-zero exit):
//! - typed field / enum value / variant tag that the spec does not define;
//! - spec enum value missing from an `open_enum!` (it would fall into `Other`);
//! - spec union branch with no Rust variant and no passthrough decision;
//! - stale entries in `passthrough` / `extensions` (path no longer exists or
//!   is now typed).
//!
//! Warnings (exit 0): spec object fields that are neither typed nor listed as
//! passthrough. They still reach the upstream through `extra`, but nobody
//! has reviewed them yet.
//!
//! Paths in reports and tables are dotted wire paths from the entry point,
//! e.g. `request.messages[].assistant.tool_calls[].function.arguments`.
//! Union branches appear as their discriminator value (`assistant`,
//! `image_url`) or, for untagged unions, as `#string` / `#array` / `#object`.
//! In the decision tables a `*` segment matches any single path segment,
//! `prefix*` a segment starting with `prefix`, and `**` any number of
//! segments (including none).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde_json::Value;

use crate::rust_types::{Field, Repr, RustItem, Variant, VariantKind, collect_items};

pub(crate) struct Entry {
    /// Root of reported paths, e.g. `request`.
    pub(crate) name: &'static str,
    /// Rust type at the root.
    pub(crate) rust: &'static str,
    /// Spec schema name at the root.
    pub(crate) schema: &'static str,
}

pub(crate) struct Suite {
    pub(crate) name: &'static str,
    /// Source directories, relative to the workspace root. Later
    /// directories only fill in names not defined by earlier ones, so a
    /// module can reuse types from a sibling module.
    pub(crate) src: &'static [&'static str],
    /// Spec document, relative to the workspace root.
    pub(crate) spec: &'static str,
    pub(crate) format: SpecFormat,
    pub(crate) entries: &'static [Entry],
    /// Spec paths deliberately not typed. Everything below them is skipped.
    pub(crate) passthrough: &'static [&'static str],
    /// Typed paths deliberately absent from the spec (vendor extensions).
    pub(crate) extensions: &'static [&'static str],
    /// Unions (or single variants, `union.tag`) where the Rust enum
    /// deliberately accepts more than the spec allows at that position.
    pub(crate) supersets: &'static [&'static str],
}

/// Format of a suite's spec document.
#[derive(Clone, Copy)]
pub(crate) enum SpecFormat {
    /// OpenAPI 3.x; schemas under `components.schemas`.
    OpenApi,
    /// Google API Discovery document; schemas under `schemas`, `$ref` is a
    /// bare schema name. Converted to the OpenAPI shape on load.
    Discovery,
}

/// Rewrites a Discovery schema tree into the OpenAPI shape the walker
/// understands: `{"$ref": "Name"}` becomes
/// `{"$ref": "#/components/schemas/Name"}`. Discovery has no
/// `oneOf`/`anyOf`, and `properties` / `items` / `enum` / `type` already
/// match, so references are the only difference that matters.
fn discovery_to_openapi(v: &mut Value) {
    match v {
        Value::Object(map) => {
            if let Some(Value::String(r)) = map.get_mut("$ref")
                && !r.starts_with('#')
            {
                *r = format!("#/components/schemas/{r}");
            }
            for child in map.values_mut() {
                discovery_to_openapi(child);
            }
        }
        Value::Array(items) => items.iter_mut().for_each(discovery_to_openapi),
        _ => {}
    }
}

/// Matches a decision-table pattern against a wire path; `*` matches one
/// segment, `prefix*` a segment with that prefix, `**` any number of
/// segments.
fn glob_match(pattern: &str, path: &str) -> bool {
    fn go(p: &[&str], s: &[&str]) -> bool {
        match (p.first(), s.first()) {
            (None, None) => true,
            (Some(&"**"), _) => go(&p[1..], s) || (!s.is_empty() && go(p, &s[1..])),
            (Some(a), Some(b)) if segment_match(a, b) => go(&p[1..], &s[1..]),
            _ => false,
        }
    }
    let p: Vec<&str> = pattern.split('.').collect();
    let s: Vec<&str> = path.split('.').collect();
    go(&p, &s)
}

/// `*` matches any segment; `prefix*` matches segments starting with
/// `prefix`; anything else must match exactly.
fn segment_match(pattern: &str, segment: &str) -> bool {
    match pattern.strip_suffix('*') {
        Some("") => true,
        Some(prefix) => segment.starts_with(prefix),
        None => pattern == segment,
    }
}

#[derive(Default)]
struct Report {
    errors: BTreeSet<String>,
    warnings: BTreeSet<String>,
    /// Passthrough / extension entries actually hit during the walk.
    used: BTreeSet<String>,
    nodes: usize,
}

pub(crate) fn run(root: &Path, suites: &[Suite]) -> Result<()> {
    let mut total_errors = 0;
    for suite in suites {
        let report = check_suite(root, suite)?;
        let mut out = String::new();
        let _ = writeln!(
            out,
            "== {} ({} spec nodes visited from {} entry points)",
            suite.name,
            report.nodes,
            suite.entries.len()
        );
        for e in &report.errors {
            let _ = writeln!(out, "  error: {e}");
        }
        for w in &report.warnings {
            let _ = writeln!(out, "  warn:  {w}");
        }
        if report.errors.is_empty() && report.warnings.is_empty() {
            let _ = writeln!(out, "  ok");
        }
        eprint!("{out}");
        total_errors += report.errors.len();
    }
    if total_errors > 0 {
        bail!("{total_errors} spec mismatch(es) found");
    }
    Ok(())
}

fn check_suite(root: &Path, suite: &Suite) -> Result<Report> {
    let spec_path = root.join(suite.spec);
    let doc: Value =
        serde_json::from_str(&std::fs::read_to_string(&spec_path).with_context(|| {
            format!(
                "reading {} (run scripts/fetch-official-specs.sh first)",
                spec_path.display()
            )
        })?)
        .with_context(|| format!("parsing {}", spec_path.display()))?;
    let doc = match suite.format {
        SpecFormat::OpenApi => doc,
        SpecFormat::Discovery => {
            let mut schemas = doc
                .get("schemas")
                .cloned()
                .context("discovery document has no schemas")?;
            discovery_to_openapi(&mut schemas);
            serde_json::json!({ "components": { "schemas": schemas } })
        }
    };
    let schemas = doc
        .pointer("/components/schemas")
        .and_then(Value::as_object)
        .context("spec has no components.schemas")?;

    let mut items = BTreeMap::new();
    for dir in suite.src {
        for (name, item) in collect_items(&root.join(dir))? {
            items.entry(name).or_insert(item);
        }
    }
    let mut w = Walker {
        spec: Spec { schemas },
        items: &items,
        passthrough: suite.passthrough,
        extensions: suite.extensions,
        supersets: suite.supersets,
        report: Report::default(),
        active: BTreeSet::new(),
    };

    for e in suite.entries {
        let schema = schemas
            .get(e.schema)
            .with_context(|| format!("entry `{}`: schema `{}` not found", e.name, e.schema))?;
        w.check_named(e.name, e.rust, schema);
    }

    for p in suite.passthrough {
        if !w.report.used.contains(*p) {
            w.report.errors.insert(format!(
                "{p}: listed as passthrough but no such spec path (removed upstream?)"
            ));
        }
    }
    for p in suite.extensions {
        if !w.report.used.contains(*p) {
            w.report.errors.insert(format!(
                "{p}: listed as extension but no typed field at this path"
            ));
        }
    }
    for p in suite.supersets {
        if !w.report.used.contains(*p) {
            w.report.errors.insert(format!(
                "{p}: listed as superset but the Rust type no longer exceeds the spec here"
            ));
        }
    }
    Ok(w.report)
}

// ---------------------------------------------------------------------------
// Spec access
// ---------------------------------------------------------------------------

struct Spec<'a> {
    schemas: &'a serde_json::Map<String, Value>,
}

/// Spec node flattened across `$ref` / `allOf` and trivial unions.
#[derive(Default)]
struct Shape<'a> {
    /// `oneOf`/`anyOf` alternatives that are not just `null`.
    alternatives: Vec<&'a Value>,
    properties: BTreeMap<&'a str, &'a Value>,
    enums: BTreeSet<String>,
    consts: BTreeSet<String>,
    items: Option<&'a Value>,
    additional: Option<&'a Value>,
    types: BTreeSet<&'a str>,
}

impl<'a> Spec<'a> {
    fn deref(&self, mut v: &'a Value) -> &'a Value {
        for _ in 0..32 {
            let Some(r) = v.get("$ref").and_then(Value::as_str) else {
                return v;
            };
            match self.schemas.get(r.rsplit('/').next().unwrap_or(r)) {
                Some(next) => v = next,
                None => return v,
            }
        }
        v
    }

    /// Merges `allOf` parts and single-alternative / nullable / open-enum
    /// unions into one shape; real unions are left in `alternatives`.
    fn shape(&self, v: &'a Value) -> Shape<'a> {
        let mut s = Shape::default();
        self.merge(v, &mut s, 0);
        s
    }

    fn merge(&self, v: &'a Value, s: &mut Shape<'a>, depth: usize) {
        if depth > 32 {
            return;
        }
        let v = self.deref(v);
        if let Some(p) = v.get("properties").and_then(Value::as_object) {
            for (k, x) in p {
                s.properties.entry(k.as_str()).or_insert(x);
            }
        }
        for e in v
            .get("enum")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if let Some(e) = e.as_str() {
                s.enums.insert(e.to_owned());
            }
        }
        if let Some(c) = v.get("const").and_then(Value::as_str) {
            s.consts.insert(c.to_owned());
        }
        if let Some(i) = v.get("items") {
            s.items.get_or_insert(i);
        }
        if let Some(a) = v.get("additionalProperties").filter(|a| a.is_object()) {
            s.additional.get_or_insert(a);
        }
        match v.get("type") {
            Some(Value::String(t)) => {
                s.types.insert(t);
            }
            Some(Value::Array(ts)) => s.types.extend(ts.iter().filter_map(Value::as_str)),
            _ => {}
        }
        for p in v
            .get("allOf")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            self.merge(p, s, depth + 1);
        }
        for key in ["anyOf", "oneOf"] {
            let Some(alts) = v.get(key).and_then(Value::as_array) else {
                continue;
            };
            let non_null: Vec<_> = alts.iter().filter(|a| !self.is_null(a)).collect();
            if non_null.len() == 1 || non_null.iter().all(|a| self.is_string(a)) {
                // Nullable wrapper, or `anyOf: [{enum: [...]}, {type: string}]`
                // (the open-enum idiom): one logical node.
                for a in non_null {
                    self.merge(a, s, depth + 1);
                }
            } else {
                s.alternatives.extend(non_null);
            }
        }
    }

    fn is_null(&self, v: &Value) -> bool {
        self.deref(v).get("type").and_then(Value::as_str) == Some("null")
    }

    fn is_string(&self, v: &'a Value) -> bool {
        let s = self.shape(v);
        s.alternatives.is_empty()
            && s.properties.is_empty()
            && s.types.iter().all(|t| *t == "string")
            && (!s.types.is_empty() || !s.enums.is_empty())
    }

    /// Discriminator values of a union branch: the `const`, or every
    /// `enum` value, of property `disc`. A branch may accept several (e.g.
    /// a tool type and its dated alias).
    fn tags_of(&self, branch: &'a Value, disc: &str) -> Vec<String> {
        let s = self.shape(branch);
        let Some(p) = s.properties.get(disc) else {
            return Vec::new();
        };
        let ps = self.shape(p);
        if ps.consts.is_empty() {
            ps.enums.into_iter().collect()
        } else {
            ps.consts.into_iter().collect()
        }
    }

    /// Expands nested unions (a branch that is itself a union) into leaves.
    fn flatten(&self, alternatives: &[&'a Value]) -> Vec<&'a Value> {
        let mut out = Vec::new();
        for alt in alternatives {
            let s = self.shape(alt);
            if s.properties.is_empty() && !s.alternatives.is_empty() {
                out.extend(self.flatten(&s.alternatives));
            } else {
                out.push(alt);
            }
        }
        out
    }

    /// Name for a union branch in paths: its first `type` discriminator
    /// value if it has one, otherwise its JSON kind.
    fn label_of(&self, branch: &'a Value) -> String {
        self.tags_of(branch, "type")
            .into_iter()
            .next()
            .unwrap_or_else(|| self.kind_of(branch).to_owned())
    }

    /// Property names of a branch (empty for non-objects).
    fn property_names(&self, branch: &'a Value) -> BTreeSet<&'a str> {
        self.shape(branch).properties.keys().copied().collect()
    }

    /// JSON kind of a branch, for untagged unions.
    fn kind_of(&self, branch: &'a Value) -> &'static str {
        let s = self.shape(branch);
        if s.items.is_some() || s.types.contains("array") {
            "#array"
        } else if !s.properties.is_empty()
            || s.types.contains("object")
            || !s.alternatives.is_empty()
        {
            "#object"
        } else if s.types.contains("string") || !s.enums.is_empty() || !s.consts.is_empty() {
            "#string"
        } else if s.types.contains("integer") || s.types.contains("number") {
            "#number"
        } else if s.types.contains("boolean") {
            "#boolean"
        } else {
            "#any"
        }
    }
}

// ---------------------------------------------------------------------------
// Rust type helpers
// ---------------------------------------------------------------------------

/// What a Rust field type means for the walk, after peeling wrappers.
enum RustShape {
    /// A named type defined in the protocol crate.
    Named(String),
    /// `Vec<T>`: recurse into the spec's `items`.
    List(Box<RustShape>),
    /// `serde_json::Value`, `Map`, `Extra`: opaque, accepts anything.
    Opaque,
    /// Scalars and other foreign types; leaf.
    Leaf,
}

fn rust_shape(ty: &syn::Type, items: &BTreeMap<String, RustItem>) -> RustShape {
    let syn::Type::Path(tp) = ty else {
        return RustShape::Leaf;
    };
    let Some(last) = tp.path.segments.last() else {
        return RustShape::Leaf;
    };
    let name = last.ident.to_string();
    let inner = match &last.arguments {
        syn::PathArguments::AngleBracketed(a) => a.args.iter().find_map(|g| match g {
            syn::GenericArgument::Type(t) => Some(t),
            _ => None,
        }),
        _ => None,
    };
    match name.as_str() {
        "Option" | "Nullable" | "Box" => inner.map_or(RustShape::Leaf, |t| rust_shape(t, items)),
        "Vec" => inner.map_or(RustShape::Leaf, |t| {
            RustShape::List(Box::new(rust_shape(t, items)))
        }),
        "Value" | "Map" | "Extra" | "HashMap" | "BTreeMap" => RustShape::Opaque,
        _ if items.contains_key(&name) => RustShape::Named(name),
        _ => RustShape::Leaf,
    }
}

fn leaf_kind(ty: &syn::Type) -> &'static str {
    let syn::Type::Path(tp) = ty else {
        return "#any";
    };
    match tp
        .path
        .segments
        .last()
        .map(|s| s.ident.to_string())
        .as_deref()
    {
        Some("String" | "str") => "#string",
        Some("bool") => "#boolean",
        Some("u8" | "u16" | "u32" | "u64" | "i32" | "i64" | "f32" | "f64") => "#number",
        _ => "#any",
    }
}

// ---------------------------------------------------------------------------
// The walk
// ---------------------------------------------------------------------------

struct Walker<'a> {
    spec: Spec<'a>,
    items: &'a BTreeMap<String, RustItem>,
    passthrough: &'a [&'a str],
    extensions: &'a [&'a str],
    supersets: &'a [&'a str],
    report: Report,
    /// (rust type, spec node) pairs on the current stack, to stop recursion
    /// on self-referential schemas.
    active: BTreeSet<(String, usize)>,
}

impl<'a> Walker<'a> {
    /// Looks `path` up in a decision table, recording the matching pattern
    /// as used.
    fn decided(&mut self, table: &'a [&'a str], path: &str) -> bool {
        match table.iter().find(|p| glob_match(p, path)) {
            Some(p) => {
                self.report.used.insert((*p).to_owned());
                true
            }
            None => false,
        }
    }

    fn is_passthrough(&mut self, path: &str) -> bool {
        self.decided(self.passthrough, path)
    }

    fn enter(&mut self, rust: &str, v: &'a Value) -> Option<(String, usize)> {
        let key = (
            rust.to_owned(),
            std::ptr::from_ref(self.spec.deref(v)) as usize,
        );
        self.active.insert(key.clone()).then_some(key)
    }

    fn check_shape(&mut self, path: &str, shape: &RustShape, v: &'a Value) {
        self.report.nodes += 1;
        match shape {
            RustShape::Named(n) => self.check_named(path, n, v),
            RustShape::List(inner) => match self.spec.shape(v).items {
                Some(items) => self.check_shape(&format!("{path}[]"), inner, items),
                None => {
                    self.report.errors.insert(format!(
                        "{path}: Rust type is a list but the spec is not an array"
                    ));
                }
            },
            RustShape::Opaque | RustShape::Leaf => {}
        }
    }

    fn check_named(&mut self, path: &str, rust: &str, v: &'a Value) {
        let Some(key) = self.enter(rust, v) else {
            return;
        };
        match self.items.get(rust) {
            None => {
                self.report
                    .errors
                    .insert(format!("{path}: Rust type `{rust}` not found"));
            }
            Some(RustItem::Struct { fields }) => self.check_struct(path, fields, None, v),
            Some(RustItem::OpenEnum { values }) => self.check_open_enum(path, values, v),
            Some(RustItem::Enum { repr, variants }) => {
                self.check_enum(path, rust, repr, variants, v)
            }
        }
        self.active.remove(&key);
    }

    /// `tag`: discriminator field written by serde on behalf of an enclosing
    /// internally tagged enum, so the struct need not declare it.
    fn check_struct(&mut self, path: &str, fields: &[Field], tag: Option<&str>, v: &'a Value) {
        let mut shape = self.spec.shape(v);
        if shape.properties.is_empty()
            && !shape.alternatives.is_empty()
            && shape
                .alternatives
                .iter()
                .all(|a| self.spec.kind_of(a) == "#object")
        {
            // A struct modelling a union of same-shaped objects (e.g. the
            // error types): compare against the union of their properties.
            shape = self
                .spec
                .shape(merge_alternatives(&self.spec, &shape.alternatives));
        }
        if shape.properties.is_empty() {
            let what = if shape.alternatives.is_empty() {
                "has no properties".to_owned()
            } else {
                format!("is a union of {} alternatives", shape.alternatives.len())
            };
            if shape.additional.is_none() {
                self.report
                    .errors
                    .insert(format!("{path}: Rust type is a struct but the spec {what}"));
            }
            return;
        }
        let ours: BTreeMap<&str, &Field> = fields.iter().map(|f| (f.wire.as_str(), f)).collect();

        for (name, f) in &ours {
            let fp = format!("{path}.{name}");
            match shape.properties.get(name) {
                Some(sv) => {
                    if self.decided(self.extensions, &fp) {
                        self.report.errors.insert(format!(
                            "{fp}: listed as extension but the spec now defines it"
                        ));
                    }
                    if self.decided(self.passthrough, &fp) {
                        self.report
                            .errors
                            .insert(format!("{fp}: both typed and listed as passthrough"));
                    }
                    let s = rust_shape(&f.ty, self.items);
                    self.check_shape(&fp, &s, sv);
                }
                None if self.decided(self.extensions, &fp) => {}
                None => {
                    self.report
                        .errors
                        .insert(format!("{fp}: typed field is not in the spec"));
                }
            }
        }
        for name in shape.properties.keys() {
            if ours.contains_key(name) || Some(*name) == tag {
                continue;
            }
            let fp = format!("{path}.{name}");
            if !self.is_passthrough(&fp) {
                self.report.warnings.insert(format!(
                    "{fp}: spec field not reviewed (forwarded via extra)"
                ));
            }
        }
    }

    fn check_open_enum(&mut self, path: &str, ours: &BTreeSet<String>, v: &'a Value) {
        let shape = self.spec.shape(v);
        let mut spec = shape.enums;
        spec.extend(shape.consts);
        if spec.is_empty() {
            self.report.errors.insert(format!(
                "{path}: Rust type is an enum but the spec lists no values"
            ));
            return;
        }
        let extra: Vec<_> = ours.difference(&spec).cloned().collect();
        if !extra.is_empty() && !self.decided(self.supersets, path) {
            self.report.errors.insert(format!(
                "{path}: enum values not in the spec: {}",
                extra.join(", ")
            ));
        }
        let missing: Vec<_> = spec.difference(ours).cloned().collect();
        if !missing.is_empty() {
            self.report.errors.insert(format!(
                "{path}: spec enum values missing (would fall into Other): {}",
                missing.join(", ")
            ));
        }
    }

    fn check_enum(
        &mut self,
        path: &str,
        rust: &str,
        repr: &Repr,
        variants: &[Variant],
        v: &'a Value,
    ) {
        let shape = self.spec.shape(v);
        let alternatives = if shape.alternatives.is_empty() {
            vec![v]
        } else {
            shape.alternatives
        };
        match repr {
            Repr::Internal(tag) => self.check_tagged(path, tag, variants, &alternatives, rust),
            Repr::Untagged => self.check_untagged(path, variants, &alternatives),
            Repr::Other => {
                self.report.errors.insert(format!(
                    "{path}: enum `{rust}` uses a serde representation the checker does not support"
                ));
            }
        }
    }

    fn check_tagged(
        &mut self,
        path: &str,
        tag: &str,
        variants: &[Variant],
        alternatives: &[&'a Value],
        rust: &str,
    ) {
        let alternatives = self.spec.flatten(alternatives);
        // Several spec branches may share a tag (e.g. three message
        // schemas); the Rust variant then models all of them together.
        let mut by_tag: BTreeMap<String, Vec<&'a Value>> = BTreeMap::new();
        for alt in &alternatives {
            let tags = self.spec.tags_of(alt, tag);
            if tags.is_empty() {
                let bp = format!("{path}.{}", self.spec.kind_of(alt));
                if !self.is_passthrough(&bp) {
                    self.report.errors.insert(format!(
                        "{path}: spec branch without a `{tag}` discriminator value"
                    ));
                }
            }
            for t in tags {
                by_tag.entry(t).or_default().push(alt);
            }
        }
        let catch_all = variants.iter().any(|x| x.untagged);
        for var in variants.iter().filter(|x| !x.untagged) {
            let bp = format!("{path}.{}", var.wire);
            match by_tag.get(var.wire.as_str()) {
                Some(alts) => {
                    let alt = if alts.len() == 1 {
                        alts[0]
                    } else {
                        merge_alternatives(&self.spec, alts)
                    };
                    self.check_variant(&bp, rust, var, alt, tag);
                }
                None if self.decided(self.supersets, path) || self.decided(self.supersets, &bp) => {
                }
                None => {
                    self.report.errors.insert(format!(
                        "{bp}: variant `{}` has no spec branch with {tag} = \"{}\"",
                        var.rust, var.wire
                    ));
                }
            }
        }
        for t in by_tag.keys() {
            if variants.iter().any(|x| !x.untagged && &x.wire == t) {
                continue;
            }
            let bp = format!("{path}.{t}");
            if !self.is_passthrough(&bp) {
                let fate = if catch_all {
                    "kept as raw JSON by the catch-all"
                } else {
                    "rejected at parse time"
                };
                self.report.errors.insert(format!(
                    "{bp}: spec branch has no Rust variant ({fate}); type it or list it as passthrough"
                ));
            }
        }
    }

    fn check_untagged(&mut self, path: &str, variants: &[Variant], alternatives: &[&'a Value]) {
        let alternatives = self.spec.flatten(alternatives);
        // Alternatives grouped by JSON kind; each keeps its label.
        let mut by_kind: BTreeMap<&'static str, Vec<(String, &'a Value)>> = BTreeMap::new();
        for alt in &alternatives {
            by_kind
                .entry(self.spec.kind_of(alt))
                .or_default()
                .push((self.spec.label_of(alt), alt));
        }
        let mut claimed: BTreeSet<String> = BTreeSet::new();
        let mut catch_all = false;
        for var in variants {
            let VariantKind::Newtype(ty) = &var.kind else {
                continue;
            };
            let shape = rust_shape(ty, self.items);
            let kind = self.rust_kind(&shape, ty);
            if kind == "#any" {
                catch_all = true;
                continue;
            }
            let Some(candidates) = by_kind.get(kind) else {
                let bp = format!("{path}.{kind}");
                if !self.decided(self.supersets, path) && !self.decided(self.supersets, &bp) {
                    self.report.errors.insert(format!(
                        "{path}.{kind}: variant `{}` matches no spec alternative",
                        var.rust
                    ));
                }
                continue;
            };
            // Several object branches in one union: a struct variant claims
            // only the branches that define all of its required fields.
            let mut targets: Vec<(String, &'a Value)> = candidates.clone();
            if let RustShape::Named(n) = &shape
                && let Some(RustItem::Struct { fields }) = self.items.get(n)
                && candidates.len() > 1
            {
                let fits: Vec<_> = candidates
                    .iter()
                    .filter(|(_, alt)| {
                        let props = self.spec.property_names(alt);
                        fields
                            .iter()
                            .filter(|f| !f.optional)
                            .all(|f| props.contains(f.wire.as_str()))
                    })
                    .cloned()
                    .collect();
                if !fits.is_empty() {
                    targets = fits;
                }
            }
            // A tagged Rust enum covers several tagged spec branches at once:
            // check it against all of them together, as one union.
            if let RustShape::Named(n) = &shape
                && let Some(RustItem::Enum {
                    repr: Repr::Internal(tag),
                    variants: inner,
                }) = self.items.get(n)
                && targets.len() > 1
            {
                let alts: Vec<&'a Value> = targets.iter().map(|(_, a)| *a).collect();
                self.check_tagged(path, tag, inner, &alts, n);
                claimed.extend(targets.into_iter().map(|(l, _)| l));
                continue;
            }
            // A struct claiming several branches models them together.
            let is_struct = matches!(
                &shape,
                RustShape::Named(n) if matches!(self.items.get(n), Some(RustItem::Struct { .. }))
            );
            if is_struct && targets.len() > 1 {
                let alts: Vec<&'a Value> = targets.iter().map(|(_, a)| *a).collect();
                let label = if targets.iter().all(|(l, _)| *l == targets[0].0) {
                    targets[0].0.clone()
                } else {
                    kind.to_owned()
                };
                let merged = merge_alternatives(&self.spec, &alts);
                self.check_shape(&format!("{path}.{label}"), &shape, merged);
                claimed.extend(targets.into_iter().map(|(l, _)| l));
                continue;
            }
            for (label, alt) in targets {
                self.check_shape(&format!("{path}.{label}"), &shape, alt);
                claimed.insert(label);
            }
        }
        for (kind, alts) in &by_kind {
            for (label, _) in alts {
                if claimed.contains(label) {
                    continue;
                }
                let bp = format!("{path}.{label}");
                // An opaque catch-all silently absorbs anonymous branches;
                // named branches still need an explicit decision.
                let anonymous = label.starts_with('#');
                if (catch_all && anonymous) || self.is_passthrough(&bp) {
                    continue;
                }
                let fate = if catch_all {
                    "kept as raw JSON by the catch-all"
                } else {
                    "rejected at parse time"
                };
                self.report.errors.insert(format!(
                    "{bp}: spec {kind} alternative has no Rust variant ({fate}); type it or list it as passthrough"
                ));
            }
        }
    }

    fn check_variant(&mut self, path: &str, rust: &str, var: &Variant, alt: &'a Value, tag: &str) {
        self.report.nodes += 1;
        match &var.kind {
            VariantKind::Struct => {
                if let Some(RustItem::Struct { fields }) =
                    self.items.get(&format!("{rust}::{}", var.rust))
                {
                    self.check_struct(path, fields, Some(tag), alt);
                }
            }
            VariantKind::Newtype(ty) => match rust_shape(ty, self.items) {
                RustShape::Named(n) => {
                    if let Some(RustItem::Struct { fields }) = self.items.get(&n) {
                        if let Some(key) = self.enter(&n, alt) {
                            self.check_struct(path, fields, Some(tag), alt);
                            self.active.remove(&key);
                        }
                    } else {
                        self.check_named(path, &n, alt);
                    }
                }
                other => self.check_shape(path, &other, alt),
            },
            VariantKind::Unit => {}
        }
    }

    /// JSON kind a Rust newtype payload deserializes from.
    fn rust_kind(&self, shape: &RustShape, ty: &syn::Type) -> &'static str {
        match shape {
            RustShape::List(_) => "#array",
            RustShape::Opaque => "#any",
            RustShape::Named(n) => match self.items.get(n) {
                Some(RustItem::OpenEnum { .. }) => "#string",
                Some(RustItem::Struct { .. } | RustItem::Enum { .. }) => "#object",
                None => "#any",
            },
            RustShape::Leaf => leaf_kind(ty),
        }
    }
}

/// Builds `{properties: {p: {anyOf: [alt1.p, alt2.p, …]}}}` from a union of
/// object schemas. The synthetic node is leaked: xtask is a short-lived
/// process and this keeps every spec node at the same lifetime.
fn merge_alternatives<'a>(spec: &Spec<'a>, alternatives: &[&'a Value]) -> &'a Value {
    let mut props: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    for alt in alternatives {
        for (k, v) in spec.shape(alt).properties {
            props.entry(k.to_owned()).or_default().push(v.clone());
        }
    }
    let properties: serde_json::Map<String, Value> = props
        .into_iter()
        .map(|(k, vs)| (k, serde_json::json!({ "anyOf": vs })))
        .collect();
    Box::leak(Box::new(
        serde_json::json!({ "type": "object", "properties": properties }),
    ))
}

/// Workspace root, derived from this crate's manifest directory.
pub(crate) fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf)
}
