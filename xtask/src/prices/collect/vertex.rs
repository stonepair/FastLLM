//! Parses model price tables from Google Cloud's public Gemini and partner price pages.

use std::collections::BTreeMap;

use anyhow::{Context, Result, ensure};
use html5ever::{parse_document, tendril::TendrilSink};
use markup5ever_rcdom::{Handle, NodeData, RcDom};
use reqwest::{Url, blocking::Client};
use serde_json::{Map, Value, json};

pub(super) const PUBLIC: &str = "https://cloud.google.com/model-garden/pricing";
const PARTNER: &str = "https://cloud.google.com/model-garden/partner-models/pricing";

pub(super) fn collect(client: &Client) -> Result<Vec<Value>> {
    let mut quotes = Vec::new();
    for page in [PUBLIC, PARTNER] {
        let mut url = Url::parse(page)?;
        url.query_pairs_mut().append_pair("hl", "en");
        let bytes = super::response(client, url)?;
        let html = String::from_utf8(bytes).context("Vertex price page is not UTF-8")?;
        let rows = parse(page, &html).with_context(|| format!("parsing {page}"))?;
        ensure!(!rows.is_empty(), "no model prices found on {page}");
        quotes.extend(rows);
    }
    Ok(quotes)
}

fn element(node: &Handle) -> &str {
    match &node.data {
        NodeData::Element { name, .. } => name.local.as_ref(),
        _ => "",
    }
}

fn attribute(node: &Handle, key: &str) -> Option<String> {
    let NodeData::Element { attrs, .. } = &node.data else {
        return None;
    };
    attrs
        .borrow()
        .iter()
        .find(|attr| {
            let name: &str = attr.name.local.as_ref();
            name == key
        })
        .map(|attr| attr.value.to_string())
}

fn descendants(root: &Handle) -> impl Iterator<Item = Handle> {
    let mut pending = vec![root.clone()];
    std::iter::from_fn(move || {
        let next = pending.pop()?;
        pending.extend(next.children.borrow().iter().rev().cloned());
        Some(next)
    })
}

fn parent(node: &Handle) -> Option<Handle> {
    let current = node.parent.take();
    let parent = current.as_ref().and_then(std::rc::Weak::upgrade);
    node.parent.set(current);
    parent
}

fn text(node: &Handle) -> String {
    let mut text = String::new();
    for node in descendants(node) {
        if let NodeData::Text { contents } = &node.data {
            for word in contents.borrow().split_whitespace() {
                if !text.is_empty() {
                    text.push(' ');
                }
                text.push_str(word);
            }
        }
    }
    text
}

fn table_rows<'a>(node: &'a Handle, group: &'a str) -> impl Iterator<Item = Handle> + 'a {
    node.children
        .borrow()
        .clone()
        .into_iter()
        .filter(move |node| element(node) == group)
        .flat_map(|node| node.children.borrow().clone())
        .filter(|node| element(node) == "tr")
}

/// Expands row and column spans so a model or region applies to every meter
/// covered by that cell.
fn grid(rows: impl Iterator<Item = Handle>) -> Result<Vec<Vec<String>>> {
    let mut inherited = BTreeMap::<usize, (usize, String)>::new();
    let mut grid = Vec::new();
    for row in rows {
        let mut cells = BTreeMap::new();
        inherited.retain(|column, (remaining, value)| {
            cells.insert(*column, value.clone());
            *remaining -= 1;
            *remaining > 0
        });
        let mut column = 0;
        for cell in row
            .children
            .borrow()
            .iter()
            .filter(|cell| matches!(element(cell), "td" | "th"))
        {
            let colspan = span(cell, "colspan")?;
            let rowspan = span(cell, "rowspan")?;
            while cells.contains_key(&column) {
                column += 1;
            }
            ensure!(
                column + colspan <= 128,
                "unexpected width in Vertex price table"
            );
            let value = text(cell);
            for index in column..column + colspan {
                ensure!(
                    cells.insert(index, value.clone()).is_none(),
                    "overlapping Vertex table spans"
                );
                if rowspan > 1 {
                    inherited.insert(index, (rowspan - 1, value.clone()));
                }
            }
            column += colspan;
        }
        if let Some((&last, _)) = cells.last_key_value() {
            let mut values = vec![String::new(); last + 1];
            for (index, value) in cells {
                values[index] = value;
            }
            grid.push(values);
        }
    }
    Ok(grid)
}

fn span(cell: &Handle, name: &str) -> Result<usize> {
    let attribute = attribute(cell, name);
    let span = attribute
        .as_deref()
        .unwrap_or("1")
        .parse::<usize>()
        .context("invalid Vertex table span")?;
    ensure!(
        (1..=512).contains(&span),
        "unsupported Vertex table span {span}"
    );
    Ok(span)
}

fn headings(rows: &[Vec<String>]) -> Vec<String> {
    let width = rows.iter().map(Vec::len).max().unwrap_or(0);
    (0..width)
        .map(|index| {
            let mut parts = rows
                .iter()
                .filter_map(|row| row.get(index))
                .filter(|text| !text.is_empty())
                .collect::<Vec<_>>();
            parts.dedup();
            parts
                .into_iter()
                .map(String::as_str)
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect()
}

fn parse(page: &str, html: &str) -> Result<Vec<Value>> {
    let document = parse_document(RcDom::default(), Default::default()).one(html);
    let tabs = descendants(&document.document)
        .filter(|node| attribute(node, "role").as_deref() == Some("tab"))
        .filter_map(|tab| Some((attribute(&tab, "id")?, text(&tab))))
        .collect::<BTreeMap<_, _>>();
    let mut section = String::new();
    let mut quotes = Vec::new();
    for node in descendants(&document.document) {
        match element(&node) {
            "h2" | "h3" | "h4" => {
                section = text(&node);
                continue;
            }
            "table" => {}
            _ => continue,
        }
        let headers = headings(&grid(table_rows(&node, "thead"))?);
        let Some(model_column) = headers
            .iter()
            .position(|key| matches!(key.as_str(), "Model" | "Gemini model" | "Open Source Model"))
        else {
            continue;
        };
        let mut tab_labels = std::iter::successors(parent(&node), parent)
            .filter(|node| attribute(node, "role").as_deref() == Some("tabpanel"))
            .filter_map(|node| attribute(&node, "aria-labelledby"))
            .filter_map(|id| tabs.get(&id))
            .collect::<Vec<_>>();
        tab_labels.reverse();
        let data = grid(table_rows(&node, "tbody"))?;
        // Google's tables use both HTML rowspans and blank cells to indicate
        // that later rows share the model and the descriptive columns above.
        let mut previous_model = String::new();
        let mut repeated = BTreeMap::<usize, String>::new();
        for mut row in data {
            if let Some(model) = row.get(model_column).filter(|value| !value.is_empty())
                && *model != previous_model
            {
                previous_model.clone_from(model);
                repeated.clear();
            }
            for (index, (column, value)) in headers.iter().zip(&mut row).enumerate() {
                if !matches!(
                    column.to_ascii_lowercase().as_str(),
                    "model"
                        | "open source model"
                        | "gemini model"
                        | "type"
                        | "token type"
                        | "feature"
                        | "description"
                        | "input"
                        | "output"
                        | "region"
                ) {
                    continue;
                }
                if value.is_empty() {
                    if let Some(prior) = repeated.get(&index) {
                        value.clone_from(prior);
                    }
                } else {
                    repeated.insert(index, value.clone());
                }
            }
            let Some(model) = row.get(model_column).filter(|value| !value.is_empty()) else {
                continue;
            };
            ensure!(
                row.len() <= headers.len(),
                "more cells than pricing columns in {section}"
            );
            let mut prices = Vec::new();
            let mut conditions = Map::new();
            let mut token_type = None;
            for (index, (column, value)) in headers.iter().zip(&row).enumerate() {
                if index == model_column || column.is_empty() || value.is_empty() {
                    continue;
                }
                if column.to_ascii_lowercase().contains("price") {
                    if value.contains('$')
                        || matches!(
                            value.to_ascii_lowercase().as_str(),
                            "no charge" | "free" | "free of charge"
                        )
                    {
                        prices.push(json!({"column": column, "value": value}));
                    }
                } else if column.eq_ignore_ascii_case("type")
                    || column.eq_ignore_ascii_case("token type")
                {
                    token_type = Some(value);
                } else {
                    conditions.insert(column.clone(), json!(value));
                }
            }
            if prices.is_empty() {
                continue;
            }
            let mut quote = json!({
                "model_label": model,
                "page": page,
                "section": section,
                "tabs": tab_labels,
                "conditions": conditions,
                "prices": prices,
            });
            if let Some(token_type) = token_type {
                quote["type"] = json!(token_type);
            }
            quotes.push(quote);
        }
    }
    Ok(quotes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_tab_tier_and_row_spans() -> Result<()> {
        let html = r#"
          <h2>Example models</h2>
          <button role="tab" id="priority">Priority</button>
          <div role="tabpanel" aria-labelledby="priority">
            <table>
              <thead><tr><th rowspan="2">Model</th><th rowspan="2">Type</th><th colspan="2">Price (/1M tokens)</th></tr>
                      <tr><th>≤ 200K</th><th>&gt; 200K</th></tr></thead>
              <tbody><tr><td rowspan="2">Example</td><td>Input</td><td>$2</td><td>$4</td></tr>
                      <tr><td>Output</td><td>$6</td><td>Not available</td></tr>
                      <tr><td></td><td>Batch Input</td><td>$1</td><td>Not available</td></tr></tbody>
            </table>
          </div>"#;
        let quotes = parse(PUBLIC, html)?;
        assert_eq!(quotes.len(), 3);
        assert_eq!(
            quotes[0]["prices"][1],
            json!({"column": "Price (/1M tokens) > 200K", "value": "$4"})
        );
        assert_eq!(quotes[1]["model_label"], "Example");
        assert_eq!(quotes[1]["type"], "Output");
        assert_eq!(quotes[2]["model_label"], "Example");
        assert_eq!(quotes[2]["type"], "Batch Input");
        assert_eq!(quotes[1]["tabs"], json!(["Priority"]));
        assert_eq!(
            quotes[1]["prices"]
                .as_array()
                .context("missing rates")?
                .len(),
            1
        );
        Ok(())
    }
}
