//! What an upstream lists, as last checked by an admin, and what
//! follows for routing.
//!
//! An admin checks an upstream's model listing by hand. The listing
//! is kept in the upstream's `settings.upstream_models` (see
//! [`Listing`]); nothing is changed by the check itself. From it follow:
//!
//! - **delisted**: the upstream's models whose upstream name the listing no
//!   longer has. The relay stops sending them to this upstream (other
//!   upstreams still serve them), until the admin removes them, keeps them
//!   anyway (some upstreams list only part of what they serve; until the
//!   next check, which reports them again if still missing), or a later
//!   check finds them again.
//! - **new**: listed models the upstream does not serve under any name,
//!   for the admin to add or ignore.
//!
//! As in new-api's upstream model update, nothing is added or removed
//! without the admin; unlike it, a delisted model is not left to fail on
//! every request in the meantime.

use std::collections::BTreeSet;

use serde_json::{Map, Value};

/// The `settings` key the listing is kept under.
pub const SETTING: &str = "upstream_models";

/// The last check of an upstream's listing, and the admin's
/// answers to it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Listing {
    /// Unix milliseconds of the check; `None` when never checked.
    pub checked_at: Option<i64>,
    /// Upstream model names the listing had.
    pub listed: BTreeSet<String>,
    /// Listed models the admin does not want offered as new. Cleared by
    /// the next check, which offers them again if they are still new.
    pub ignored: BTreeSet<String>,
    /// Upstream models (client names) the admin keeps serving although
    /// the listing lacks them. Cleared by the next check, which reports
    /// them again if they are still missing.
    pub kept: BTreeSet<String>,
}

fn names(v: Option<&Value>) -> BTreeSet<String> {
    v.and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect()
}

impl Listing {
    /// The listing in an upstream's settings; empty when never checked.
    #[must_use]
    pub fn of(settings: &Map<String, Value>) -> Self {
        let Some(v) = settings.get(SETTING) else {
            return Self::default();
        };
        Self {
            checked_at: v.get("checked_at").and_then(Value::as_i64),
            listed: names(v.get("listed")),
            ignored: names(v.get("ignored")),
            kept: names(v.get("kept")),
        }
    }

    /// The listing as stored.
    #[must_use]
    pub fn to_value(&self) -> Value {
        serde_json::json!({
            "checked_at": self.checked_at,
            "listed": self.listed,
            "ignored": self.ignored,
            "kept": self.kept,
        })
    }

    /// Whether the relay may send `model` (client name, sent upstream as
    /// `upstream`) to this upstream: never checked, listed, or kept.
    #[must_use]
    pub fn allows(&self, model: &str, sent_as: &str) -> bool {
        self.checked_at.is_none() || self.listed.contains(sent_as) || self.kept.contains(model)
    }

    /// The upstream's models the listing lacks and the admin has not kept,
    /// as client names. `models` are `(client, upstream)` pairs.
    #[must_use]
    pub fn delisted<'a>(
        &self,
        models: impl IntoIterator<Item = (&'a str, &'a str)>,
    ) -> Vec<String> {
        models
            .into_iter()
            .filter(|(m, u)| !self.allows(m, u))
            .map(|(m, _)| m.to_owned())
            .collect()
    }

    /// Listed models the upstream serves under no name (neither as a
    /// client name nor as a mapping's upstream name), and not ignored.
    #[must_use]
    pub fn new_models<'a>(
        &self,
        models: impl IntoIterator<Item = (&'a str, &'a str)>,
    ) -> Vec<String> {
        let mut covered = BTreeSet::new();
        for (m, u) in models {
            covered.insert(m);
            covered.insert(u);
        }
        self.listed
            .iter()
            .filter(|l| !covered.contains(l.as_str()) && !self.ignored.contains(*l))
            .cloned()
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn listing(listed: &[&str]) -> Listing {
        Listing {
            checked_at: Some(1),
            listed: listed.iter().map(|s| (*s).to_owned()).collect(),
            ..Listing::default()
        }
    }

    #[test]
    fn never_checked_allows_everything() {
        let l = Listing::default();
        assert!(l.allows("m", "m"));
        assert!(l.delisted([("m", "m")]).is_empty());
        assert!(l.new_models([("m", "m")]).is_empty());
    }

    #[test]
    fn delisted_is_by_upstream_name_unless_kept() {
        let mut l = listing(&["gpt-4o", "o3"]);
        let models = [("alias", "gpt-4o"), ("old", "old"), ("o3", "o3")];
        assert_eq!(l.delisted(models), ["old"]);
        l.kept.insert("old".into());
        assert!(l.delisted(models).is_empty());
    }

    #[test]
    fn new_models_skip_served_mapped_and_ignored() {
        let mut l = listing(&["gpt-4o", "o3", "new-a", "new-b"]);
        let models = [("alias", "gpt-4o"), ("o3", "o3")];
        assert_eq!(l.new_models(models), ["new-a", "new-b"]);
        l.ignored.insert("new-b".into());
        assert_eq!(l.new_models(models), ["new-a"]);
    }

    #[test]
    fn round_trips_through_settings() {
        let mut l = listing(&["a"]);
        l.ignored.insert("b".into());
        l.kept.insert("c".into());
        let mut settings = Map::new();
        settings.insert(SETTING.into(), l.to_value());
        assert_eq!(Listing::of(&settings), l);
    }
}
