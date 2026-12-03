//! [`rfc3339`]: the one RFC 3339 spelling of an instant in control-plane
//! bodies (project and dataset `createdAt`):
//! `YYYY-MM-DDTHH:MM:SS`, then the fraction of a second with its trailing
//! zeros dropped (none when whole), then `Z` in UTC or `±HH:MM`. That is
//! the `time` crate's `Rfc3339` format, which every such body used before
//! this home existed; document, listener and comment times have their own
//! spellings ([`Timestamp::document_text`](super::Timestamp::document_text),
//! [`Timestamp::event_text`](super::Timestamp::event_text),
//! [`Timestamp::millis_text`](super::Timestamp::millis_text)).

use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

/// An instant RFC 3339 cannot spell: a year outside 0000..=9999, or an
/// offset with seconds.
#[derive(Debug, thiserror::Error)]
#[error("{at} has no RFC 3339 spelling: {source}")]
pub struct Rfc3339Error {
    at: OffsetDateTime,
    #[source]
    source: time::error::Format,
}

/// `at` as RFC 3339 text (the module header has the shape). O(1), one
/// allocation.
///
/// # Errors
/// [`Rfc3339Error`] for an instant RFC 3339 cannot spell.
pub fn rfc3339(at: OffsetDateTime) -> Result<String, Rfc3339Error> {
    at.format(&Rfc3339)
        .map_err(|source| Rfc3339Error { at, source })
}

#[cfg(test)]
mod tests {
    use time::format_description::well_known::Rfc3339;
    use time::{Date, Duration, Month, OffsetDateTime, UtcOffset};

    use super::rfc3339;

    /// 2026-12-03T09:04:05Z plus `nanos`.
    fn at(nanos: i64) -> OffsetDateTime {
        OffsetDateTime::from_unix_timestamp(1_796_288_645).unwrap() + Duration::nanoseconds(nanos)
    }

    /// The shapes clients have seen: whole seconds without a fraction, a
    /// fraction without trailing zeros (up to nanoseconds), `Z` for UTC.
    #[test]
    fn the_fraction_drops_trailing_zeros_and_utc_is_z() {
        let cases = [
            (0, "2026-12-03T09:04:05Z"),
            (500_000_000, "2026-12-03T09:04:05.5Z"),
            (678_000_000, "2026-12-03T09:04:05.678Z"),
            (678_901_000, "2026-12-03T09:04:05.678901Z"),
            (678_901_234, "2026-12-03T09:04:05.678901234Z"),
        ];
        for (nanos, text) in cases {
            assert_eq!(rfc3339(at(nanos)).unwrap(), text);
            // Byte for byte what the bodies wrote before.
            assert_eq!(at(nanos).format(&Rfc3339).unwrap(), text);
        }
    }

    #[test]
    fn another_offset_is_spelled_as_hours_and_minutes() {
        let local = at(0).to_offset(UtcOffset::from_hms(1, 30, 0).unwrap());
        assert_eq!(rfc3339(local).unwrap(), "2026-12-03T10:34:05+01:30");
    }

    #[test]
    fn an_offset_with_seconds_has_no_spelling() {
        let odd = Date::from_calendar_date(2026, Month::December, 3)
            .unwrap()
            .midnight()
            .assume_offset(UtcOffset::from_hms(0, 0, 30).unwrap());
        let error = rfc3339(odd).unwrap_err();
        assert!(
            error.to_string().contains("no RFC 3339 spelling"),
            "{error}"
        );
    }
}
