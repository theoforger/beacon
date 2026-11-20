// SPDX-License-Identifier: GPL-3.0-or-later

//! Durations and dates as podcast feeds write them, which is often loosely.

use std::time::Duration;

use jiff::{Timestamp, fmt::rfc2822};

/// Parse a duration written as `SS`, `MM:SS` or `HH:MM:SS`, each optionally
/// with `.mmm`. Covers `<itunes:duration>` and Podlove Normal Play Time.
pub fn parse_npt(value: &str) -> Option<Duration> {
    let (clock, millis) = match value.trim().split_once('.') {
        Some((clock, fraction)) => {
            let digits: String = fraction.chars().take(3).collect();
            if digits.is_empty() {
                return None;
            }
            let scale = 10u64.pow(3 - digits.len() as u32);
            (clock, digits.parse::<u64>().ok()? * scale)
        }
        None => (value.trim(), 0),
    };
    let parts: Vec<&str> = clock.split(':').collect();
    if parts.len() > 3 {
        return None;
    }
    let mut seconds = 0u64;
    for part in parts {
        if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        seconds = seconds.checked_mul(60)?.checked_add(part.parse().ok()?)?;
    }
    Some(Duration::from_millis(
        seconds.checked_mul(1000)?.checked_add(millis)?,
    ))
}

/// Parse a `<pubDate>`. RFC 2822 is the standard, but feeds also get the
/// weekday wrong or use RFC 3339, so try those too.
pub fn parse_date(value: &str) -> Option<Timestamp> {
    let value = value.trim();
    let without_weekday = value.split_once(',').map_or(value, |(_, rest)| rest.trim());
    rfc2822::parse(value)
        .or_else(|_| rfc2822::parse(without_weekday))
        .map(|d| d.timestamp())
        .or_else(|_| value.parse::<Timestamp>())
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn npt_formats() {
        assert_eq!(parse_npt("0"), Some(Duration::ZERO));
        assert_eq!(parse_npt("3120"), Some(Duration::from_secs(3120)));
        assert_eq!(parse_npt("52:00"), Some(Duration::from_secs(3120)));
        assert_eq!(parse_npt("01:02:03"), Some(Duration::from_secs(3723)));
        assert_eq!(parse_npt(" 00:00:01.5 "), Some(Duration::from_millis(1500)));
        assert_eq!(parse_npt("1.250"), Some(Duration::from_millis(1250)));
    }

    #[test]
    fn npt_rejects_garbage() {
        for bad in [
            "",
            "abc",
            "1:2:3:4",
            "-5",
            "1:",
            "1.",
            "+3",
            "18446744073709551.999",
        ] {
            assert_eq!(parse_npt(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn dates() {
        let expected = "2026-10-27T08:00:00Z".parse::<jiff::Timestamp>().unwrap();
        assert_eq!(parse_date("Tue, 27 Oct 2026 08:00:00 GMT"), Some(expected));
        assert_eq!(
            parse_date("Tue, 27 Oct 2026 09:00:00 +0100"),
            Some(expected)
        );
        assert_eq!(parse_date("Tue, 27 Oct 2026 01:00:00 PDT"), Some(expected));
        // Wrong weekday, as some feeds publish.
        assert_eq!(parse_date("Mon, 27 Oct 2026 08:00:00 GMT"), Some(expected));
        assert_eq!(parse_date("27 Oct 2026 08:00:00 GMT"), Some(expected));
        assert_eq!(parse_date("2026-10-27T08:00:00Z"), Some(expected));
        // Zone names from RFC 822, as older feeds write them.
        assert_eq!(parse_date("Tue, 27 Oct 2026 04:00:00 EDT"), Some(expected));
        assert_eq!(parse_date("Tue, 27 Oct 2026 08:00:00 UT"), Some(expected));
        assert_eq!(parse_date("yesterday"), None);
    }
}
