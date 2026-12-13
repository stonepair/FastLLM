//! Spending quotas: how much an account or an API key may spend, in total
//! and per calendar period, and which limit a request runs into first.
//!
//! Each quota level uses the same two caps:
//!
//! - a **total** that never resets, and
//! - a **period** cap per day, week (starting Monday) or month, in the
//!   gateway's time zone. Periods are calendar periods, so they line up
//!   with invoices, unlike litellm's "30 days from creation".
//!
//! A period's spend is stored with the period's start. When a charge or a
//! check falls in a later period, the count starts again from zero: no
//! job resets anything.

use chrono::{Datelike, Duration, FixedOffset, NaiveDate, TimeZone, Utc};

/// How long a period quota lasts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Period {
    Day,
    /// Monday to Sunday.
    Week,
    Month,
}

impl Period {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Day => "day",
            Self::Week => "week",
            Self::Month => "month",
        }
    }

    #[must_use]
    pub fn from_name(s: &str) -> Option<Self> {
        match s {
            "day" => Some(Self::Day),
            "week" => Some(Self::Week),
            "month" => Some(Self::Month),
            _ => None,
        }
    }

    /// Unix seconds at which the period containing `now` began, in `tz`.
    #[must_use]
    pub fn start(self, now: i64, tz: FixedOffset) -> i64 {
        let local = tz
            .timestamp_opt(now, 0)
            .single()
            .unwrap_or_else(|| tz.from_utc_datetime(&Utc::now().naive_utc()));
        let day = local.date_naive();
        let first = match self {
            Self::Day => day,
            Self::Week => day - Duration::days(i64::from(day.weekday().num_days_from_monday())),
            Self::Month => day.with_day(1).unwrap_or(day),
        };
        midnight(first, tz)
    }

    /// Unix seconds at which the period containing `now` ends (the next
    /// one begins).
    #[must_use]
    pub fn end(self, now: i64, tz: FixedOffset) -> i64 {
        let start = self.start(now, tz);
        let local = tz.timestamp_opt(start, 0).single().map(|d| d.date_naive());
        let Some(first) = local else {
            return start + 86_400;
        };
        let next = match self {
            Self::Day => first + Duration::days(1),
            Self::Week => first + Duration::days(7),
            Self::Month => {
                let (y, m) = if first.month() == 12 {
                    (first.year() + 1, 1)
                } else {
                    (first.year(), first.month() + 1)
                };
                NaiveDate::from_ymd_opt(y, m, 1).unwrap_or(first + Duration::days(31))
            }
        };
        midnight(next, tz)
    }
}

fn midnight(day: NaiveDate, tz: FixedOffset) -> i64 {
    let naive = day.and_hms_opt(0, 0, 0).unwrap_or_default();
    tz.from_local_datetime(&naive)
        .single()
        .map_or_else(|| naive.and_utc().timestamp(), |d| d.timestamp())
}

/// The caps on one level and what it has spent, as loaded.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Quota {
    /// micro-USD the level may spend in all; `None`: no cap.
    pub total: Option<i64>,
    /// Spent in all, micro-USD.
    pub spent: i64,
    /// Per-period cap; `None`: no cap.
    pub period: Option<(Period, i64)>,
    /// Spent in the period that began at `period_start`.
    pub period_spent: i64,
    /// Unix seconds; 0 when nothing was ever spent in a period.
    pub period_start: i64,
}

/// Which cap a level ran into.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Exceeded {
    Total,
    /// The period cap; the period ends (and the quota frees up) at the
    /// given Unix second.
    Period(Period, i64),
}

impl Quota {
    /// What the level spent in the period containing `now`: the stored
    /// count if it is for this period, else nothing yet.
    #[must_use]
    pub fn spent_this_period(&self, now: i64, tz: FixedOffset) -> i64 {
        match self.period {
            Some((p, _)) if self.period_start >= p.start(now, tz) => self.period_spent,
            _ => 0,
        }
    }

    /// micro-USD the level may still spend, given `extra` charged since
    /// it was loaded, and which cap that is; `None` when uncapped.
    #[must_use]
    pub fn left(&self, extra: i64, now: i64, tz: FixedOffset) -> Option<(i64, Exceeded)> {
        let total = self.total.map(|t| {
            (
                t.saturating_sub(self.spent.saturating_add(extra)),
                Exceeded::Total,
            )
        });
        let period = self.period.map(|(p, cap)| {
            let used = self.spent_this_period(now, tz).saturating_add(extra);
            (
                cap.saturating_sub(used),
                Exceeded::Period(p, p.end(now, tz)),
            )
        });
        match (total, period) {
            (Some(a), Some(b)) => Some(if b.0 < a.0 { b } else { a }),
            (a, b) => a.or(b),
        }
    }

    /// The cap this level has run out of, if any.
    #[must_use]
    pub fn exceeded(&self, extra: i64, now: i64, tz: FixedOffset) -> Option<Exceeded> {
        self.left(extra, now, tz)
            .and_then(|(left, which)| (left <= 0).then_some(which))
    }

    /// Fraction of the period cap used, 0..=1 and beyond, for alerts.
    #[must_use]
    pub fn period_used(&self, now: i64, tz: FixedOffset) -> Option<f64> {
        let (_, cap) = self.period?;
        #[allow(clippy::cast_precision_loss)]
        Some(if cap == 0 {
            1.0
        } else {
            self.spent_this_period(now, tz) as f64 / cap as f64
        })
    }
}

/// Adds `amount` charged at `now` to a stored period count: the count and
/// start to write back. A charge in a later period than the stored one
/// starts a new count.
#[must_use]
pub fn add_to_period(
    period: Option<Period>,
    spent: i64,
    start: i64,
    amount: i64,
    now: i64,
    tz: FixedOffset,
) -> (i64, i64) {
    match period {
        None => (spent.saturating_add(amount), start),
        Some(p) => {
            let current = p.start(now, tz);
            if start >= current {
                (spent.saturating_add(amount), start)
            } else {
                (amount, current)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn utc() -> FixedOffset {
        FixedOffset::east_opt(0).unwrap()
    }

    fn at(s: &str) -> i64 {
        chrono::DateTime::parse_from_rfc3339(s).unwrap().timestamp()
    }

    #[test]
    fn calendar_periods() {
        // Wednesday 2026-11-25 15:00 UTC.
        let now = at("2026-11-25T15:00:00Z");
        assert_eq!(Period::Day.start(now, utc()), at("2026-11-25T00:00:00Z"));
        assert_eq!(Period::Day.end(now, utc()), at("2026-11-26T00:00:00Z"));
        assert_eq!(Period::Week.start(now, utc()), at("2026-11-23T00:00:00Z"));
        assert_eq!(Period::Week.end(now, utc()), at("2026-11-30T00:00:00Z"));
        assert_eq!(Period::Month.start(now, utc()), at("2026-11-01T00:00:00Z"));
        assert_eq!(Period::Month.end(now, utc()), at("2026-12-01T00:00:00Z"));
        let dec = at("2026-12-31T23:00:00Z");
        assert_eq!(Period::Month.end(dec, utc()), at("2027-01-01T00:00:00Z"));
    }

    #[test]
    fn periods_follow_the_time_zone() {
        let shanghai = FixedOffset::east_opt(8 * 3600).unwrap();
        // 2026-11-30 20:00 UTC is already December 1st in Shanghai.
        let now = at("2026-11-30T20:00:00Z");
        assert_eq!(
            Period::Month.start(now, shanghai),
            at("2026-12-01T00:00:00+08:00")
        );
        assert_eq!(Period::Month.start(now, utc()), at("2026-11-01T00:00:00Z"));
    }

    #[test]
    fn the_tighter_cap_wins_and_old_periods_count_as_empty() {
        let now = at("2026-11-25T15:00:00Z");
        let q = Quota {
            total: Some(100),
            spent: 90,
            period: Some((Period::Day, 50)),
            period_spent: 45,
            period_start: at("2026-11-25T00:00:00Z"),
        };
        // 10 left in total, 5 today: today's is tighter.
        assert_eq!(
            q.left(0, now, utc()),
            Some((5, Exceeded::Period(Period::Day, at("2026-11-26T00:00:00Z"))))
        );
        assert_eq!(q.exceeded(4, now, utc()), None);
        assert!(matches!(
            q.exceeded(5, now, utc()),
            Some(Exceeded::Period(..))
        ));
        // Tomorrow, the day's count is stale: only the total binds.
        let tomorrow = at("2026-11-26T01:00:00Z");
        assert_eq!(q.left(0, tomorrow, utc()), Some((10, Exceeded::Total)));
        assert_eq!(Quota::default().left(1_000, now, utc()), None, "uncapped");
    }

    #[test]
    fn charges_in_a_new_period_start_the_count_again() {
        let monday = at("2026-11-23T00:00:00Z");
        let wed = at("2026-11-25T12:00:00Z");
        assert_eq!(
            add_to_period(Some(Period::Week), 30, monday, 5, wed, utc()),
            (35, monday)
        );
        let next_tue = at("2026-12-01T09:00:00Z");
        assert_eq!(
            add_to_period(Some(Period::Week), 35, monday, 5, next_tue, utc()),
            (5, at("2026-11-30T00:00:00Z"))
        );
    }
}
