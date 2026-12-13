//! Amount and time formatting shared by the commands.

/// A USD amount like `20`, `0.5` or `-3` as micro-USD, exactly: parsed as
/// a decimal string, never through a float.
pub(crate) fn parse_usd(s: &str) -> Result<i64, String> {
    let s = s.trim();
    let (neg, digits) = s.strip_prefix('-').map_or((false, s), |d| (true, d));
    let (whole, frac) = digits.split_once('.').unwrap_or((digits, ""));
    let bad = || format!("`{s}` is not an amount in USD, like 20 or 0.25");
    if whole.is_empty() && frac.is_empty()
        || !whole.bytes().all(|b| b.is_ascii_digit())
        || !frac.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(bad());
    }
    if frac.len() > 6 {
        return Err(format!(
            "`{s}`: at most 6 decimal places (one micro-dollar)"
        ));
    }
    let whole: i64 = if whole.is_empty() {
        0
    } else {
        whole.parse().map_err(|_| bad())?
    };
    let frac: i64 = format!("{frac:0<6}").parse().map_err(|_| bad())?;
    let micro = whole
        .checked_mul(1_000_000)
        .and_then(|w| w.checked_add(frac))
        .ok_or_else(|| format!("`{s}` is too large"))?;
    Ok(if neg { -micro } else { micro })
}

/// micro-USD as a decimal string: `1500000` is `1.5`.
pub(crate) fn usd(micro: i64) -> String {
    let sign = if micro < 0 { "-" } else { "" };
    let m = micro.unsigned_abs();
    let frac = format!("{:06}", m % 1_000_000);
    let frac = frac.trim_end_matches('0');
    if frac.is_empty() {
        format!("{sign}{}", m / 1_000_000)
    } else {
        format!("{sign}{}.{frac}", m / 1_000_000)
    }
}

/// A rough span like `3d`, `5h`, `12m` or `40s`.
pub(crate) fn ago_or_in(secs: i64) -> String {
    let s = secs.max(0);
    match s {
        0..60 => format!("{s}s"),
        60..3_600 => format!("{}m", s / 60),
        3_600..86_400 => format!("{}h", s / 3_600),
        _ => format!("{}d", s / 86_400),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usd_parses_exactly() {
        assert_eq!(parse_usd("20"), Ok(20_000_000));
        assert_eq!(parse_usd("0.5"), Ok(500_000));
        assert_eq!(parse_usd(".25"), Ok(250_000));
        assert_eq!(parse_usd("2.50"), Ok(2_500_000));
        assert_eq!(parse_usd("0.000001"), Ok(1), "one micro-dollar");
        assert_eq!(parse_usd("-3"), Ok(-3_000_000));
        assert_eq!(parse_usd("0.1"), Ok(100_000), "no float rounding");
        assert!(parse_usd("0.0000001").is_err(), "below a micro-dollar");
        for bad in ["", ".", "1.2.3", "abc", "1e3", "$5", "--1"] {
            assert!(parse_usd(bad).is_err(), "{bad:?}");
        }
        assert!(parse_usd("99999999999999999").is_err(), "overflow");
    }

    #[test]
    fn usd_formats_back() {
        for (micro, s) in [
            (20_000_000, "20"),
            (500_000, "0.5"),
            (1, "0.000001"),
            (-1_500_000, "-1.5"),
            (0, "0"),
        ] {
            assert_eq!(usd(micro), s);
            assert_eq!(parse_usd(s), Ok(micro));
        }
    }
}
