//! [`Timestamp`]: a transaction's instant, microseconds since the Unix
//! epoch in UTC, and the one home of its three wire spellings: the
//! document fields `_createdAt`/`_updatedAt` ([`Timestamp::document_text`],
//! Sanity's canonical whole seconds), the listener event and history
//! `timestamp` ([`Timestamp::event_text`], microseconds), and the times the server writes into a comment
//! (`lastEditedAt`, a reaction's `addedAt`: [`Timestamp::millis_text`],
//! JavaScript's `Date#toISOString`, as Studio writes them itself).
//!
//! Client-given `_createdAt`/`_updatedAt` text is parsed with
//! [`str::parse`] (RFC 3339, the one rule for every write and the seed
//! import).
//!
//! The write path stores the microseconds (`documents.updated_at`,
//! `txn_index.committed_at`) and keeps `_updatedAt` monotone per document
//! with [`Timestamp::after`] (write-path design H3).

use std::fmt::Write as _;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use time::format_description::well_known::Rfc3339;
use time::{Duration, OffsetDateTime, UtcOffset};

/// An instant with microsecond precision, in UTC, within the years
/// 0000..=9999 that RFC 3339 text can spell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Timestamp(OffsetDateTime);

/// `0000-01-01T00:00:00Z` in microseconds since the Unix epoch.
const MIN_MICROS: i64 = -62_167_219_200_000_000;
/// `9999-12-31T23:59:59.999999Z` in microseconds since the Unix epoch.
const MAX_MICROS: i64 = 253_402_300_799_999_999;

/// An instant outside `0000-01-01T00:00:00Z..=9999-12-31T23:59:59.999999Z`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error(
    "{micros} µs since the Unix epoch is outside \
     0000-01-01T00:00:00Z..=9999-12-31T23:59:59.999999Z"
)]
pub struct TimestampOutOfRange {
    /// The microseconds that were out of range (saturated at the `i64`
    /// bounds for an instant beyond them).
    pub micros: i64,
}

/// Text that is not a timestamp: not RFC 3339, or an instant outside the
/// supported years once converted to UTC.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum TimestampParseError {
    /// Not RFC 3339 text.
    #[error("not an RFC 3339 timestamp: {0}")]
    Syntax(#[source] time::error::Parse),
    /// RFC 3339, but outside the supported range in UTC.
    #[error(transparent)]
    OutOfRange(#[from] TimestampOutOfRange),
}

impl Timestamp {
    /// The instant `micros` microseconds after the Unix epoch.
    pub fn from_micros(micros: i64) -> Result<Self, TimestampOutOfRange> {
        if !(MIN_MICROS..=MAX_MICROS).contains(&micros) {
            return Err(TimestampOutOfRange { micros });
        }
        // In range, so `time` represents it.
        OffsetDateTime::UNIX_EPOCH
            .checked_add(Duration::microseconds(micros))
            .map(Self)
            .ok_or(TimestampOutOfRange { micros })
    }

    /// Microseconds since the Unix epoch (the inverse of
    /// [`Timestamp::from_micros`]).
    pub fn micros(self) -> i64 {
        // Whole seconds are floored, the microsecond field is non-negative,
        // and the range (|µs| < 2^58) cannot overflow.
        self.0.unix_timestamp() * 1_000_000 + i64::from(self.0.microsecond())
    }

    /// `self` as a `time` instant in UTC.
    pub const fn to_offset_date_time(self) -> OffsetDateTime {
        self.0
    }

    /// The later of `self` and one microsecond after `previous`: a
    /// document's next `_updatedAt` never goes back, even when this node's
    /// clock is behind the one that wrote `previous` (H3 clamp). At the end
    /// of the range (`9999-12-31T23:59:59.999999Z`) it stays at `previous`.
    #[must_use]
    pub fn after(self, previous: Self) -> Self {
        let next = previous
            .0
            .checked_add(Duration::microseconds(1))
            .filter(|next| next.year() <= 9999)
            .map_or(previous, Self);
        self.max(next)
    }

    /// `YYYY-MM-DDTHH:MM:SSZ`: the instant truncated to whole seconds, as
    /// the server writes `_createdAt`/`_updatedAt`.
    /// One allocation (the write path formats a transaction's clock once).
    pub fn document_text(self) -> String {
        let mut text = seconds(self.0, "YYYY-MM-DDTHH:MM:SSZ".len());
        text.push('Z');
        text
    }

    /// `YYYY-MM-DDTHH:MM:SS.mmmZ`: the instant truncated to milliseconds,
    /// always three digits, JavaScript's `Date#toISOString` (Studio's own
    /// spelling of the comment times the server sets for it).
    pub fn millis_text(self) -> String {
        let mut text = seconds(self.0, "YYYY-MM-DDTHH:MM:SS.mmmZ".len());
        written(write!(text, ".{:03}Z", self.0.millisecond()));
        text
    }

    /// `YYYY-MM-DDTHH:MM:SS.ffffffZ`: the instant with microseconds, as
    /// listener events and the history API spell `timestamp`.
    pub fn event_text(self) -> String {
        let mut text = seconds(self.0, "YYYY-MM-DDTHH:MM:SS.ffffffZ".len());
        written(write!(text, ".{:06}Z", self.0.microsecond()));
        text
    }

    /// `YYYY-MM-DDTHH:MM:SS[.f*]Z`: canonical RFC 3339 in UTC with trailing
    /// fractional zeros dropped (none when whole seconds), matching
    /// [`rfc3339`](super::rfc3339) for control-plane wire DTOs.
    pub fn rfc3339_text(self) -> String {
        let micros = self.0.microsecond();
        if micros == 0 {
            return self.document_text();
        }
        let mut text = seconds(self.0, "YYYY-MM-DDTHH:MM:SS.ffffffZ".len());
        written(write!(text, ".{micros:06}"));
        while text.ends_with('0') {
            text.pop();
        }
        text.push('Z');
        text
    }
}

impl Serialize for Timestamp {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.rfc3339_text())
    }
}

impl<'de> Deserialize<'de> for Timestamp {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        text.parse().map_err(serde::de::Error::custom)
    }
}

impl FromStr for Timestamp {
    type Err = TimestampParseError;

    /// RFC 3339 text in any offset, truncated to microseconds. O(length).
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let at = OffsetDateTime::parse(text, &Rfc3339).map_err(TimestampParseError::Syntax)?;
        Ok(Self::try_from(at)?)
    }
}

impl TryFrom<OffsetDateTime> for Timestamp {
    type Error = TimestampOutOfRange;

    /// `at` in UTC, truncated to microseconds; outside the years 0000..=9999
    /// in UTC is out of range (never a panic: an offset can carry a valid
    /// local time past the last representable UTC instant).
    fn try_from(at: OffsetDateTime) -> Result<Self, Self::Error> {
        let extra = at.nanosecond() % 1_000;
        let truncated = at - Duration::nanoseconds(i64::from(extra));
        let beyond = || TimestampOutOfRange {
            micros: if truncated.year() < 0 {
                i64::MIN
            } else {
                i64::MAX
            },
        };
        let utc = truncated
            .checked_to_offset(UtcOffset::UTC)
            .ok_or_else(beyond)?;
        if (0..=9999).contains(&utc.year()) {
            Ok(Self(utc))
        } else {
            Err(beyond())
        }
    }
}

/// `YYYY-MM-DDTHH:MM:SS` of a UTC instant, in a string with room for
/// `capacity` bytes (one allocation for the text the caller completes).
fn seconds(at: OffsetDateTime, capacity: usize) -> String {
    let mut text = String::with_capacity(capacity);
    written(write!(
        text,
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}",
        at.year(),
        u8::from(at.month()),
        at.day(),
        at.hour(),
        at.minute(),
        at.second()
    ));
    text
}

/// Writing into a `String` cannot fail (it grows or aborts).
fn written(result: std::fmt::Result) {
    if result.is_err() {
        unreachable!("formatting into a String never fails");
    }
}

#[cfg(test)]
mod tests {
    use time::{Duration, OffsetDateTime, UtcOffset};

    use super::Timestamp;

    /// 2026-12-03T09:04:05.678901Z.
    fn instant() -> Timestamp {
        Timestamp::from_micros(1_796_288_645_678_901).unwrap()
    }

    #[test]
    fn document_text_is_whole_seconds_in_utc() {
        assert_eq!(instant().document_text(), "2026-12-03T09:04:05Z");
    }

    #[test]
    fn event_text_has_microseconds() {
        assert_eq!(instant().event_text(), "2026-12-03T09:04:05.678901Z");
        let whole = Timestamp::from_micros(1_796_288_645_000_000).unwrap();
        assert_eq!(whole.event_text(), "2026-12-03T09:04:05.000000Z");
    }

    #[test]
    fn millis_text_is_javascript_to_iso_string() {
        assert_eq!(instant().millis_text(), "2026-12-03T09:04:05.678Z");
        let whole = Timestamp::from_micros(1_796_288_645_000_999).unwrap();
        assert_eq!(whole.millis_text(), "2026-12-03T09:04:05.000Z");
    }

    #[test]
    fn micros_round_trips_on_both_sides_of_the_epoch() {
        for micros in [
            1_796_288_645_678_901,
            0,
            -1,
            -500_000,
            super::MIN_MICROS,
            super::MAX_MICROS,
        ] {
            assert_eq!(Timestamp::from_micros(micros).unwrap().micros(), micros);
        }
    }

    #[test]
    fn after_never_goes_back() {
        let micros = 1_796_288_645_678_901;
        let at = |micros| Timestamp::from_micros(micros).unwrap();
        assert_eq!(at(micros).after(at(micros + 5_000)), at(micros + 5_001));
        assert_eq!(at(micros).after(at(micros - 5_000)), at(micros));
        assert_eq!(at(micros).after(at(micros)), at(micros + 1));
    }

    #[test]
    fn converts_from_any_offset_and_truncates_to_micros() {
        let at = OffsetDateTime::from_unix_timestamp(1_796_288_645).unwrap()
            + Duration::nanoseconds(678_901_999);
        let local = at.to_offset(UtcOffset::from_hms(1, 0, 0).unwrap());
        assert_eq!(Timestamp::try_from(local).unwrap(), instant());
        assert_eq!(
            instant().to_offset_date_time(),
            at - Duration::nanoseconds(999)
        );
    }

    #[test]
    fn out_of_range_is_an_error() {
        assert!(Timestamp::from_micros(i64::MAX).is_err());
        let before_year_zero = OffsetDateTime::from_unix_timestamp(-62_167_219_201).unwrap();
        assert!(Timestamp::try_from(before_year_zero).is_err());
    }

    /// The range ends are the RFC 3339 ones, spelled with four-digit years.
    #[test]
    fn the_range_is_years_0000_to_9999() {
        let min = Timestamp::from_micros(super::MIN_MICROS).unwrap();
        let max = Timestamp::from_micros(super::MAX_MICROS).unwrap();
        assert_eq!(min.event_text(), "0000-01-01T00:00:00.000000Z");
        assert_eq!(max.event_text(), "9999-12-31T23:59:59.999999Z");
        assert!(Timestamp::from_micros(super::MIN_MICROS - 1).is_err());
        assert_eq!(
            Timestamp::from_micros(super::MAX_MICROS + 1),
            Err(super::TimestampOutOfRange {
                micros: super::MAX_MICROS + 1
            })
        );
        assert_eq!(max.after(max), max);
        assert_eq!(
            min.after(min),
            Timestamp::from_micros(super::MIN_MICROS + 1).unwrap()
        );
    }

    #[test]
    fn parses_rfc3339_in_any_offset_and_rejects_everything_else() {
        let parsed: Timestamp = "2026-12-03T10:04:05.678901+01:00".parse().unwrap();
        assert_eq!(parsed, instant());
        for text in ["yesterday", "2026-12-03", "2026-13-03T09:04:05Z", ""] {
            assert!(text.parse::<Timestamp>().is_err(), "{text}");
        }
    }

    #[test]
    fn rfc3339_text_past_year_9999_in_utc_is_out_of_range() {
        let error = "9999-12-31T23:00:00-05:00"
            .parse::<Timestamp>()
            .unwrap_err();
        assert!(
            matches!(error, super::TimestampParseError::OutOfRange(_)),
            "{error:?}"
        );
    }

    #[test]
    fn rfc3339_text_and_serde_match_control_plane_spelling() {
        for (micros, expected) in [
            (1_796_288_645_000_000, "2026-12-03T09:04:05Z"),
            (1_796_288_645_500_000, "2026-12-03T09:04:05.5Z"),
            (1_796_288_645_678_000, "2026-12-03T09:04:05.678Z"),
            (1_796_288_645_678_901, "2026-12-03T09:04:05.678901Z"),
        ] {
            let ts = Timestamp::from_micros(micros).unwrap();
            assert_eq!(ts.rfc3339_text(), expected);
            assert_eq!(
                ts.rfc3339_text(),
                crate::rfc3339(ts.to_offset_date_time()).unwrap()
            );
            let json = serde_json::to_string(&ts).unwrap();
            assert_eq!(json, format!("\"{expected}\""));
            let back: Timestamp = serde_json::from_str(&json).unwrap();
            assert_eq!(back, ts);
        }
        assert!(serde_json::from_str::<Timestamp>("\"not-a-timestamp\"").is_err());
    }
}
