//! Times in the UI (ruling R40): shown and entered in the configured zone
//! (`TIVIO_TIMEZONE`, an IANA name, default `Europe/Berlin`), stored and
//! sent as UTC instants. The zone rules come with the binary (bundled tzdb),
//! so the result does not depend on the host's zoneinfo.

use jiff::civil::DateTime;
use jiff::tz::{AmbiguousOffset, TimeZone};
use jiff::{Timestamp, Zoned};

use crate::i18n::Lang;

/// Zone of the UI when `TIVIO_TIMEZONE` is not set.
pub const DEFAULT_TIMEZONE: &str = "Europe/Berlin";

/// The zone of an IANA name (`Europe/Berlin`, `UTC`).
pub fn zone(name: &str) -> Result<TimeZone, jiff::Error> {
    TimeZone::get(name.trim())
}

fn zoned(tz: &TimeZone, ms: i64) -> Option<Zoned> {
    Timestamp::from_millisecond(ms)
        .ok()
        .map(|t| t.to_zoned(tz.clone()))
}

/// `27.11.2026, 20:17` (de) or `2026-11-27 20:17` (en); `–` when out of range.
pub fn format_minutes(tz: &TimeZone, lang: Lang, ms: i64) -> String {
    let Some(z) = zoned(tz, ms) else {
        return "–".to_owned();
    };
    format!(
        "{}{}{:02}:{:02}",
        format_day(&z, lang),
        separator(lang),
        z.hour(),
        z.minute()
    )
}

/// Between day and time: `27.11.2026, 20:17` / `2026-11-27 20:17`.
fn separator(lang: Lang) -> &'static str {
    match lang {
        Lang::De => ", ",
        Lang::En => " ",
    }
}

/// Like [`format_minutes`] with seconds (audit log).
pub fn format_seconds(tz: &TimeZone, lang: Lang, ms: i64) -> String {
    let Some(z) = zoned(tz, ms) else {
        return "–".to_owned();
    };
    format!(
        "{}{}{:02}:{:02}:{:02}",
        format_day(&z, lang),
        separator(lang),
        z.hour(),
        z.minute(),
        z.second()
    )
}

/// The calendar day: `27.11.2026` (de) or `2026-11-27` (en).
pub fn format_date(tz: &TimeZone, lang: Lang, ms: i64) -> String {
    zoned(tz, ms).map_or_else(|| "–".to_owned(), |z| format_day(&z, lang))
}

fn format_day(z: &Zoned, lang: Lang) -> String {
    let (y, m, d) = (z.year(), z.month(), z.day());
    match lang {
        Lang::De => format!("{d:02}.{m:02}.{y}"),
        Lang::En => format!("{y}-{m:02}-{d:02}"),
    }
}

/// Why a local date and time was not accepted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalTimeError {
    /// Not `YYYY-MM-DDTHH:MM[:SS]`, or no such date.
    Invalid,
    /// The time is skipped by a clock change (spring forward).
    Gap,
}

/// Fixed-width decimal field of an ASCII string.
fn field(s: &str, range: std::ops::Range<usize>) -> Option<i64> {
    let part = s.get(range)?;
    if !part.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    part.parse().ok()
}

/// `YYYY-MM-DDTHH:MM[:SS]` (the value of `<input type="datetime-local">`)
/// read in `tz`, as milliseconds since the epoch. A time skipped by a clock
/// change is refused; a time that occurs twice (fall back) is the earlier
/// instant.
pub fn parse_local(tz: &TimeZone, value: &str) -> Result<i64, LocalTimeError> {
    use LocalTimeError::Invalid;
    let s = value.trim();
    if !s.is_ascii() || !(s.len() == 16 || s.len() == 19) {
        return Err(Invalid);
    }
    let b = s.as_bytes();
    if b[4] != b'-' || b[7] != b'-' || !matches!(b[10], b'T' | b' ') || b[13] != b':' {
        return Err(Invalid);
    }
    let second = if s.len() == 19 {
        if b[16] != b':' {
            return Err(Invalid);
        }
        field(s, 17..19).ok_or(Invalid)?
    } else {
        0
    };
    let num = |r| field(s, r).ok_or(Invalid);
    let year = num(0..4)?;
    if !(1970..=9999).contains(&year) {
        return Err(Invalid);
    }
    let small = |n: i64| i8::try_from(n).map_err(|_| Invalid);
    let dt = DateTime::new(
        i16::try_from(year).map_err(|_| Invalid)?,
        small(num(5..7)?)?,
        small(num(8..10)?)?,
        small(num(11..13)?)?,
        small(num(14..16)?)?,
        small(second)?,
        0,
    )
    .map_err(|_| Invalid)?;
    let ambiguous = tz.to_ambiguous_timestamp(dt);
    if matches!(ambiguous.offset(), AmbiguousOffset::Gap { .. }) {
        return Err(LocalTimeError::Gap);
    }
    let ts = ambiguous.earlier().map_err(|_| Invalid)?;
    Ok(ts.as_millisecond())
}

/// A PostgREST `timestamptz` (`2026-11-27T19:17:38.5+00:00`, `…Z`, with a
/// space instead of `T`) in milliseconds.
pub fn parse_timestamp(value: &str) -> Option<i64> {
    let s = value.trim();
    if !s.is_ascii() || s.len() < 20 {
        return None;
    }
    s.parse::<Timestamp>().ok().map(|t| t.as_millisecond())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn berlin() -> TimeZone {
        zone("Europe/Berlin").unwrap()
    }

    fn utc_ms(s: &str) -> i64 {
        s.parse::<Timestamp>().unwrap().as_millisecond()
    }

    #[test]
    fn zones() {
        assert!(zone("Europe/Berlin").is_ok());
        assert!(zone(" UTC ").is_ok());
        assert!(zone("Mars/Olympus").is_err());
        assert!(zone("").is_err());
    }

    #[test]
    fn display_in_summer_and_winter() {
        let tz = berlin();
        // CEST (+02:00)
        let summer = utc_ms("2026-07-01T10:15:30Z");
        assert_eq!(format_minutes(&tz, Lang::De, summer), "01.07.2026, 12:15");
        assert_eq!(format_minutes(&tz, Lang::En, summer), "2026-07-01 12:15");
        assert_eq!(
            format_seconds(&tz, Lang::De, summer),
            "01.07.2026, 12:15:30"
        );
        // CET (+01:00), crossing midnight
        let winter = utc_ms("2026-11-27T23:30:00Z");
        assert_eq!(format_minutes(&tz, Lang::De, winter), "28.11.2026, 00:30");
        assert_eq!(format_date(&tz, Lang::De, winter), "28.11.2026");
        assert_eq!(format_date(&tz, Lang::En, winter), "2026-11-28");
        assert_eq!(format_minutes(&tz, Lang::De, i64::MAX), "–");
        let utc = zone("UTC").unwrap();
        assert_eq!(format_minutes(&utc, Lang::De, winter), "27.11.2026, 23:30");
    }

    #[test]
    fn local_input() {
        let tz = berlin();
        assert_eq!(
            parse_local(&tz, "2026-11-20T21:15"),
            Ok(utc_ms("2026-11-20T20:15:00Z"))
        );
        assert_eq!(
            parse_local(&tz, "2026-07-01T12:00:05"),
            Ok(utc_ms("2026-07-01T10:00:05Z"))
        );
        for bad in [
            "",
            "gestern",
            "2026-02-30T10:00",
            "2026-11-20",
            "2026-13-01T00:00",
            "2026-11-20T24:00",
            "1969-12-31T23:59",
            "202ä-11-27T10:00",
            "2026-11-27T10:0ä",
            "2026-11-27T10:00:6",
        ] {
            assert_eq!(parse_local(&tz, bad), Err(LocalTimeError::Invalid), "{bad}");
        }
    }

    #[test]
    fn clock_changes() {
        let tz = berlin();
        // 29.03.2026: 02:00 → 03:00, 02:30 does not exist.
        assert_eq!(
            parse_local(&tz, "2026-03-29T02:30"),
            Err(LocalTimeError::Gap)
        );
        // 25.10.2026: 03:00 → 02:00, 02:30 happens twice; the earlier (CEST).
        assert_eq!(
            parse_local(&tz, "2026-10-25T02:30"),
            Ok(utc_ms("2026-10-25T00:30:00Z"))
        );
    }

    #[test]
    fn timestamps() {
        assert_eq!(
            parse_timestamp("2026-11-27T19:17:38.5+00:00"),
            Some(utc_ms("2026-11-27T19:17:38.5Z"))
        );
        assert_eq!(
            parse_timestamp("2026-11-27T20:17:38+01:00"),
            Some(utc_ms("2026-11-27T19:17:38Z"))
        );
        assert_eq!(
            parse_timestamp("2026-11-27 19:17:38.123456Z"),
            Some(utc_ms("2026-11-27T19:17:38.123Z"))
        );
        assert_eq!(parse_timestamp("gestern"), None);
        assert_eq!(parse_timestamp("2026-11-27T19:17:38"), None);
        assert_eq!(parse_timestamp("2026-11-27T19:17:3ä+00:00"), None);
    }
}
