//! Tags: `key: value` labels on teams and accounts, for sorting and
//! reports. They never change quotas, access or routing.
//!
//! An item has at most one value per key, so a report grouped by a key
//! counts every item once. Keys compare without case (`Dept` and `dept`
//! are one key) and are stored as first written; values compare exactly,
//! after trimming, so "R&D" and "R&D " are one value but "R&D" and "RD"
//! are two (the console suggests existing values to keep them aligned).

use std::collections::BTreeMap;

/// Most tags on one item.
pub const MAX_TAGS: usize = 20;

/// Why a set of tags was refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TagError {
    #[error("a tag key must be 1 to 32 characters")]
    Key,
    #[error("the value of tag `{0}` must be 1 to 64 characters")]
    Value(String),
    #[error("tag `{0}` is given twice; an item has one value per key")]
    Duplicate(String),
    #[error("at most {MAX_TAGS} tags")]
    TooMany,
}

/// A tag as stored: key and value, trimmed.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Tag {
    pub key: String,
    pub value: String,
}

/// Trims and checks `tags`, sorted by key.
///
/// # Errors
/// An empty or overlong key or value, a key given twice (in any case),
/// or more than [`MAX_TAGS`].
pub fn normalize(tags: impl IntoIterator<Item = (String, String)>) -> Result<Vec<Tag>, TagError> {
    let mut out: BTreeMap<String, Tag> = BTreeMap::new();
    for (k, v) in tags {
        let key = k.trim();
        let value = v.trim();
        if key.is_empty() || key.chars().count() > 32 {
            return Err(TagError::Key);
        }
        if value.is_empty() || value.chars().count() > 64 {
            return Err(TagError::Value(key.to_owned()));
        }
        let fold = key.to_lowercase();
        if out.contains_key(&fold) {
            return Err(TagError::Duplicate(key.to_owned()));
        }
        out.insert(
            fold,
            Tag {
                key: key.to_owned(),
                value: value.to_owned(),
            },
        );
    }
    if out.len() > MAX_TAGS {
        return Err(TagError::TooMany);
    }
    Ok(out.into_values().collect())
}

/// The value of `key` (any case) among `tags`, if the item has it.
#[must_use]
pub fn value_of<'a>(tags: &'a [Tag], key: &str) -> Option<&'a str> {
    let key = key.trim().to_lowercase();
    tags.iter()
        .find(|t| t.key.to_lowercase() == key)
        .map(|t| t.value.as_str())
}

/// Spend and usage summed for one row of a report.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Totals {
    pub requests: u64,
    pub failed: u64,
    /// micro-USD.
    pub cost: i64,
    pub input_tokens: u64,
    pub output_tokens: u64,
}

impl Totals {
    pub fn add(&mut self, o: &Self) {
        self.requests += o.requests;
        self.failed += o.failed;
        self.cost += o.cost;
        self.input_tokens += o.input_tokens;
        self.output_tokens += o.output_tokens;
    }
}

/// Rolls up `rows` (an item id, e.g. a team, and its totals) by the
/// value of `key` on each item, as `tags_of` gives them. Items without
/// the tag, and rows with no item, land under `None`. Sorted by cost,
/// dearest first; ties by value.
#[must_use]
pub fn by_tag<F>(
    rows: &[(Option<i64>, Totals)],
    key: &str,
    tags_of: F,
) -> Vec<(Option<String>, Totals)>
where
    F: Fn(i64) -> Option<Vec<Tag>>,
{
    let mut acc: BTreeMap<Option<String>, Totals> = BTreeMap::new();
    for (item, totals) in rows {
        let value = item
            .and_then(&tags_of)
            .and_then(|t| value_of(&t, key).map(str::to_owned));
        acc.entry(value).or_default().add(totals);
    }
    let mut out: Vec<_> = acc.into_iter().collect();
    out.sort_by(|a, b| b.1.cost.cmp(&a.1.cost).then_with(|| a.0.cmp(&b.0)));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kv(k: &str, v: &str) -> (String, String) {
        (k.to_owned(), v.to_owned())
    }

    #[test]
    fn tags_are_trimmed_and_one_per_key() {
        let t = normalize([kv(" 部门 ", " 研发 "), kv("Region", "east")]).unwrap();
        assert_eq!(
            t.iter()
                .map(|t| (t.key.as_str(), t.value.as_str()))
                .collect::<Vec<_>>(),
            [("Region", "east"), ("部门", "研发")]
        );
        assert_eq!(
            normalize([kv("Dept", "a"), kv("dept", "b")]),
            Err(TagError::Duplicate("dept".into()))
        );
        assert_eq!(normalize([kv("", "a")]), Err(TagError::Key));
        assert_eq!(normalize([kv("k", " ")]), Err(TagError::Value("k".into())));
        let many: Vec<_> = (0..=MAX_TAGS).map(|i| kv(&format!("k{i}"), "v")).collect();
        assert_eq!(normalize(many), Err(TagError::TooMany));
        assert_eq!(value_of(&t, "region"), Some("east"));
    }

    #[test]
    fn reports_roll_up_by_a_tags_value() {
        let spend = |cost| Totals {
            requests: 1,
            cost,
            ..Totals::default()
        };
        let rows = [
            (Some(1), spend(30)),
            (Some(2), spend(20)),
            (Some(3), spend(5)),
            (None, spend(1)),
        ];
        let tags = |id: i64| {
            Some(match id {
                1 | 2 => normalize([kv("dept", "eng")]).unwrap(),
                _ => Vec::new(),
            })
        };
        let r = by_tag(&rows, "Dept", tags);
        assert_eq!(r[0].0.as_deref(), Some("eng"));
        assert_eq!((r[0].1.cost, r[0].1.requests), (50, 2));
        assert_eq!(
            (r[1].0.as_deref(), r[1].1.cost),
            (None, 6),
            "untagged and no team"
        );
    }
}
