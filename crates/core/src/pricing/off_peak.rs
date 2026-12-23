//! DeepSeek's time-of-day tariff, attached to the published price.

use chrono::{DateTime, Datelike, NaiveDate, TimeDelta, Timelike, Utc};
use serde::{Deserialize, Serialize};

/// DeepSeek's discounted token rates and mainland China holiday periods.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OffPeakPrice {
    pub input: i64,
    pub output: i64,
    pub cache_read: i64,
    /// Weekday peak windows as half-open Beijing hours.
    pub peak_hours: [[u8; 2]; 2],
    /// Inclusive Beijing dates as `YYYYMMDD`, sorted by start date.
    pub holidays: Vec<[u32; 2]>,
}

impl OffPeakPrice {
    pub(super) fn applies(&self, at: DateTime<Utc>) -> bool {
        // DeepSeek charges peak rates only on weekdays outside holidays.
        let Some(local) = at.naive_utc().checked_add_signed(TimeDelta::hours(8)) else {
            return false;
        };
        if local.weekday().number_from_monday() > 5
            || !self
                .peak_hours
                .iter()
                .any(|&[start, end]| (u32::from(start)..u32::from(end)).contains(&local.hour()))
        {
            return true;
        }
        let day = u32::try_from(local.year()).unwrap_or_default() * 10_000
            + local.month() * 100
            + local.day();
        self.holidays
            .iter()
            .any(|[start, end]| (*start..=*end).contains(&day))
    }

    pub(super) fn valid_for(&self, price: &super::Price) -> bool {
        let valid_date = |stamp: u32| {
            let year = i32::try_from(stamp / 10_000).ok()?;
            NaiveDate::from_ymd_opt(year, stamp / 100 % 100, stamp % 100)
        };
        (0..=price.input).contains(&self.input)
            && (0..=price.output).contains(&self.output)
            && (0..=price.cache_read.unwrap_or(price.input)).contains(&self.cache_read)
            && price.tiers.is_empty()
            && price.service_tiers.is_empty()
            && self
                .peak_hours
                .iter()
                .all(|&[start, end]| start < end && end <= 24)
            && self.peak_hours[0][1] <= self.peak_hours[1][0]
            && self.holidays.iter().all(|&[start, end]| {
                start <= end && valid_date(start).is_some() && valid_date(end).is_some()
            })
            && self.holidays.windows(2).all(|pair| pair[0][1] < pair[1][0])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deepseek_uses_beijing_boundaries_weekends_and_holidays() -> Result<(), chrono::ParseError> {
        let price = OffPeakPrice {
            input: 150_000,
            output: 600_000,
            cache_read: 3_000,
            peak_hours: [[9, 12], [14, 18]],
            holidays: vec![[20270205, 20270213]],
        };
        for (utc, off_peak) in [
            ("2026-12-21T00:59:59Z", true),
            ("2026-12-21T01:00:00Z", false),
            ("2026-12-21T04:00:00Z", true),
            ("2026-12-21T06:00:00Z", false),
            ("2026-12-21T09:59:59Z", false),
            ("2026-12-21T10:00:00Z", true),
            ("2026-12-26T01:00:00Z", true),
            ("2027-02-05T01:00:00Z", true),
            ("2027-02-15T01:00:00Z", false),
        ] {
            let at = DateTime::parse_from_rfc3339(utc)?.with_timezone(&Utc);
            assert_eq!(price.applies(at), off_peak, "{utc}");
        }
        Ok(())
    }
}
