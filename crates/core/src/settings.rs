//! Settings: the registry of everything the platform, a customer account
//! or a person can configure, and how stored values are read and checked.
//!
//! A setting is registered once in [`ALL`]: its [`Level`], key,
//! [`Kind`] and default. Values are stored as JSON, one row per setting
//! that differs from its default (`fastllm-store`); a missing row means
//! the default. Everything that reads or writes a setting goes through
//! the registry, so a new setting needs no schema change: register it,
//! then read it where it applies.

use std::collections::HashMap;

use chrono::FixedOffset;
use serde_json::{Value, json};

use crate::reservation::ReservationLimits;

/// Who a setting belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Level {
    /// The whole gateway; its owners change it.
    Platform,
    /// One customer account; its owners and admins change it.
    Account,
    /// One signed-in person, in every account they are in; only they
    /// change it.
    Identity,
}

/// What values a setting takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Bool,
    /// A whole number in `min..=max`.
    Int {
        min: i64,
        max: i64,
    },
    /// One of these strings.
    Enum(&'static [&'static str]),
    /// A list of distinct positive ids, ascending (e.g. group ids).
    IdList,
    /// A UTC offset: `UTC`, `+08:00`, `-05:30`.
    UtcOffset,
}

/// One registered setting.
#[derive(Debug, Clone, Copy)]
pub struct Def {
    pub level: Level,
    pub key: &'static str,
    pub kind: Kind,
    /// The value when nothing is stored, as JSON text.
    default: &'static str,
}

impl Def {
    /// The default, as JSON.
    #[must_use]
    pub fn default_value(&self) -> Value {
        serde_json::from_str(self.default).unwrap_or(Value::Null)
    }

    /// Checks `v` against the setting's kind and returns it normalised
    /// (an id list sorted and deduplicated, an offset as `+HH:MM`).
    ///
    /// # Errors
    /// Says, in English, what the setting accepts.
    pub fn check(&self, v: &Value) -> Result<Value, String> {
        match self.kind {
            Kind::Bool => v
                .as_bool()
                .map(Value::Bool)
                .ok_or_else(|| "must be true or false".into()),
            Kind::Int { min, max } => match v.as_i64() {
                Some(n) if (min..=max).contains(&n) => Ok(json!(n)),
                _ => Err(format!("must be a whole number from {min} to {max}")),
            },
            Kind::Enum(values) => match v.as_str() {
                Some(s) if values.contains(&s) => Ok(json!(s)),
                _ => Err(format!("must be one of {}", values.join(", "))),
            },
            Kind::IdList => {
                let ids = v.as_array().and_then(|a| {
                    a.iter()
                        .map(|x| x.as_i64().filter(|n| *n > 0))
                        .collect::<Option<Vec<i64>>>()
                });
                let Some(mut ids) = ids else {
                    return Err("must be a list of ids".into());
                };
                ids.sort_unstable();
                ids.dedup();
                Ok(json!(ids))
            }
            Kind::UtcOffset => v
                .as_str()
                .and_then(parse_offset)
                .map(|o| json!(format_offset(o)))
                .ok_or_else(|| "must be a UTC offset such as UTC, +08:00 or -05:30".into()),
        }
    }
}

const fn def(level: Level, key: &'static str, kind: Kind, default: &'static str) -> Def {
    Def {
        level,
        key,
        kind,
        default,
    }
}

const DAYS: Kind = Kind::Int {
    min: 0,
    max: 36_500,
};
const TOKENS: Kind = Kind::Int {
    min: 1,
    max: 100_000_000,
};

/// Every setting, by level.
pub const ALL: &[Def] = &[
    // Platform.
    def(Level::Platform, "signup", Kind::Bool, "false"),
    def(
        Level::Platform,
        "customers_create_teams",
        Kind::Bool,
        "false",
    ),
    def(Level::Platform, "builtin_prices", Kind::Bool, "true"),
    def(Level::Platform, "log_retention_days", DAYS, "30"),
    def(Level::Platform, "audit_retention_days", DAYS, "365"),
    def(Level::Platform, "time_zone", Kind::UtcOffset, "\"+00:00\""),
    def(Level::Platform, "billing_reserve", Kind::Bool, "true"),
    def(
        Level::Platform,
        "billing_default_max_tokens",
        TOKENS,
        "8192",
    ),
    def(
        Level::Platform,
        "billing_max_output_tokens",
        TOKENS,
        "128000",
    ),
    def(
        Level::Platform,
        "billing_max_input_tokens",
        TOKENS,
        "200000",
    ),
    // Account.
    def(Level::Account, "default_api_key_groups", Kind::IdList, "[]"),
    def(
        Level::Account,
        "default_invite_role",
        Kind::Enum(&["admin", "member", "viewer"]),
        "\"member\"",
    ),
    // Identity.
    def(
        Level::Identity,
        "language",
        Kind::Enum(&["auto", "zh-CN", "en-US"]),
        "\"auto\"",
    ),
    def(
        Level::Identity,
        "theme",
        Kind::Enum(&["system", "light", "dark"]),
        "\"system\"",
    ),
];

/// The settings of `level`, in registry order.
pub fn of(level: Level) -> impl Iterator<Item = &'static Def> {
    ALL.iter().filter(move |d| d.level == level)
}

/// The setting `key` of `level`, if registered.
#[must_use]
pub fn find(level: Level, key: &str) -> Option<&'static Def> {
    of(level).find(|d| d.key == key)
}

/// Stored values (key → JSON) read through the registry: a key not
/// stored, or stored with a value its kind no longer accepts, reads as
/// its default.
#[derive(Debug, Clone, Default)]
pub struct Values {
    level: Option<Level>,
    stored: HashMap<String, Value>,
}

impl Values {
    #[must_use]
    pub fn new(level: Level, stored: HashMap<String, Value>) -> Self {
        Self {
            level: Some(level),
            stored,
        }
    }

    /// The effective value of `key`: the stored one if valid, else the
    /// default. A bad stored value is logged.
    ///
    /// # Panics
    /// When `key` is not a registered setting of this level: a typo in
    /// the code, caught by tests.
    #[must_use]
    pub fn get(&self, key: &str) -> Value {
        let level = self.level.unwrap_or(Level::Platform);
        let Some(d) = find(level, key) else {
            panic!("unregistered setting {key}");
        };
        match self.stored.get(key) {
            None => d.default_value(),
            Some(v) => d.check(v).unwrap_or_else(|why| {
                tracing::warn!(setting = key, %why, "stored setting is invalid; using its default");
                d.default_value()
            }),
        }
    }

    /// Whether `key` is stored (differs from its default).
    #[must_use]
    pub fn is_set(&self, key: &str) -> bool {
        self.stored.contains_key(key)
    }

    #[must_use]
    pub fn bool(&self, key: &str) -> bool {
        self.get(key).as_bool().unwrap_or(false)
    }

    #[must_use]
    pub fn int(&self, key: &str) -> i64 {
        self.get(key).as_i64().unwrap_or(0)
    }

    #[must_use]
    pub fn ids(&self, key: &str) -> Vec<i64> {
        self.get(key)
            .as_array()
            .map(|a| a.iter().filter_map(Value::as_i64).collect())
            .unwrap_or_default()
    }

    #[must_use]
    pub fn string(&self, key: &str) -> String {
        self.get(key).as_str().unwrap_or_default().to_owned()
    }
}

/// The platform's settings, read once into the form the gateway uses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlatformSettings {
    /// Anyone may sign up for a personal account.
    pub signup: bool,
    /// Customers may make team accounts of their own (with `signup`);
    /// otherwise only the platform makes teams.
    pub customers_create_teams: bool,
    /// Unpriced models are billed at the bundled official prices.
    pub builtin_prices: bool,
    /// Days of request logs kept; 0 keeps them forever.
    pub log_retention_days: u32,
    /// Days of audit entries kept; 0 keeps them forever.
    pub audit_retention_days: u32,
    /// Quota periods start at midnight here.
    pub time_zone: FixedOffset,
    /// How a billed request's largest cost is estimated; `None`: costs
    /// are not reserved (only a positive balance is checked).
    pub reservation: Option<ReservationLimits>,
}

impl Default for PlatformSettings {
    fn default() -> Self {
        Self::from_values(&Values::new(Level::Platform, HashMap::new()))
    }
}

impl PlatformSettings {
    /// Reads the platform settings from stored values (defaults for the
    /// rest).
    #[must_use]
    pub fn from_values(v: &Values) -> Self {
        let days = |k| u32::try_from(v.int(k)).unwrap_or(0);
        let tokens = |k| u64::try_from(v.int(k)).unwrap_or(1);
        Self {
            signup: v.bool("signup"),
            customers_create_teams: v.bool("customers_create_teams"),
            builtin_prices: v.bool("builtin_prices"),
            log_retention_days: days("log_retention_days"),
            audit_retention_days: days("audit_retention_days"),
            time_zone: parse_offset(&v.string("time_zone")).unwrap_or_else(utc),
            reservation: v.bool("billing_reserve").then(|| ReservationLimits {
                default_max_tokens: tokens("billing_default_max_tokens"),
                max_output_tokens: tokens("billing_max_output_tokens"),
                max_input_tokens: tokens("billing_max_input_tokens"),
            }),
        }
    }
}

fn utc() -> FixedOffset {
    crate::ledger::utc()
}

/// Parses a UTC offset: `UTC`, `Z`, `+08:00`, `-0530`, `+8`.
#[must_use]
pub fn parse_offset(v: &str) -> Option<FixedOffset> {
    let v = v.trim();
    if v.eq_ignore_ascii_case("utc") || v.eq_ignore_ascii_case("z") {
        return FixedOffset::east_opt(0);
    }
    let (sign, rest) = match v.as_bytes().first()? {
        b'+' => (1, &v[1..]),
        b'-' => (-1, &v[1..]),
        _ => return None,
    };
    let (h, m) = match rest.split_once(':') {
        Some((h, m)) => (h, m),
        None if rest.len() == 4 => (&rest[..2], &rest[2..]),
        None => (rest, "0"),
    };
    let (h, m): (i32, i32) = (h.parse().ok()?, m.parse().ok()?);
    if h > 14 || m > 59 {
        return None;
    }
    FixedOffset::east_opt(sign * (h * 3600 + m * 60))
}

/// `+08:00`, `-05:30`, `+00:00`.
#[must_use]
pub fn format_offset(o: FixedOffset) -> String {
    let s = o.local_minus_utc();
    let sign = if s < 0 { '-' } else { '+' };
    let a = s.unsigned_abs();
    format!("{sign}{:02}:{:02}", a / 3600, a % 3600 / 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn platform(pairs: &[(&str, Value)]) -> Values {
        Values::new(
            Level::Platform,
            pairs
                .iter()
                .map(|(k, v)| ((*k).to_owned(), v.clone()))
                .collect(),
        )
    }

    #[test]
    fn every_default_passes_its_own_check() {
        for d in ALL {
            assert_eq!(
                d.check(&d.default_value()).as_ref(),
                Ok(&d.default_value()),
                "{}",
                d.key
            );
        }
        let keys: Vec<_> = ALL.iter().map(|d| (d.level, d.key)).collect();
        let mut dedup = keys.clone();
        dedup.sort_by_key(|(l, k)| (format!("{l:?}"), *k));
        dedup.dedup();
        assert_eq!(keys.len(), dedup.len(), "a key is registered twice");
    }

    #[test]
    fn values_are_checked_and_normalised() {
        let days = find(Level::Platform, "log_retention_days").unwrap();
        assert_eq!(days.check(&json!(7)), Ok(json!(7)));
        assert!(days.check(&json!(-1)).unwrap_err().contains("0 to 36500"));
        assert!(days.check(&json!("7")).is_err());

        let tz = find(Level::Platform, "time_zone").unwrap();
        assert_eq!(tz.check(&json!("+8")), Ok(json!("+08:00")));
        assert_eq!(tz.check(&json!("UTC")), Ok(json!("+00:00")));
        assert_eq!(tz.check(&json!("-0530")), Ok(json!("-05:30")));
        assert!(tz.check(&json!("Asia/Shanghai")).is_err());

        let groups = find(Level::Account, "default_api_key_groups").unwrap();
        assert_eq!(groups.check(&json!([3, 1, 3])), Ok(json!([1, 3])));
        assert!(groups.check(&json!([0])).is_err());
        assert!(groups.check(&json!("1")).is_err());

        let role = find(Level::Account, "default_invite_role").unwrap();
        assert!(
            role.check(&json!("owner"))
                .unwrap_err()
                .contains("admin, member, viewer")
        );
        assert!(find(Level::Platform, "theme").is_none());
    }

    #[test]
    fn platform_settings_fall_back_to_defaults() {
        let d = PlatformSettings::default();
        assert!(!d.signup && d.builtin_prices);
        assert!(!d.customers_create_teams, "only the platform makes teams");
        assert_eq!((d.log_retention_days, d.audit_retention_days), (30, 365));
        assert_eq!(d.time_zone.local_minus_utc(), 0);
        assert_eq!(d.reservation, Some(ReservationLimits::default()));

        let s = PlatformSettings::from_values(&platform(&[
            ("signup", json!(true)),
            ("time_zone", json!("+08:00")),
            ("billing_reserve", json!(false)),
            // Stored before a range changed: read as the default.
            ("log_retention_days", json!(-3)),
        ]));
        assert!(s.signup);
        assert_eq!(s.time_zone.local_minus_utc(), 8 * 3600);
        assert_eq!(s.reservation, None);
        assert_eq!(s.log_retention_days, 30);
    }

    #[test]
    fn offsets_parse_and_print() {
        assert_eq!(
            parse_offset("+08:00").map(|o| o.local_minus_utc()),
            Some(28_800)
        );
        assert_eq!(
            parse_offset("-0530").map(|o| o.local_minus_utc()),
            Some(-19_800)
        );
        assert_eq!(parse_offset("+15"), None);
        assert_eq!(
            format_offset(FixedOffset::east_opt(-19_800).unwrap()),
            "-05:30"
        );
    }
}
