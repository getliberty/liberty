//! `_createdAt`/`_updatedAt` of imported documents: a given value must be
//! an RFC 3339 timestamp (kept as written); a missing one becomes the
//! import's time in Sanity's canonical form `YYYY-MM-DDTHH:MM:SSZ`.

use liberty_core::{Timestamp, TimestampOutOfRange, TimestampParseError};
use time::{Duration, OffsetDateTime, UtcOffset};

/// A timestamp: the text stored in the document and the instant stored in
/// the `created_at`/`updated_at` columns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Stamp {
    /// The document field's text.
    pub(crate) text: String,
    /// The same instant.
    pub(crate) at: OffsetDateTime,
}

impl Stamp {
    /// `at` truncated to whole seconds in UTC, as canonical text; an
    /// instant outside the years 0000..=9999 has no such text.
    pub(crate) fn canonical(at: OffsetDateTime) -> Result<Self, TimestampOutOfRange> {
        let at = at.to_offset(UtcOffset::UTC);
        let at = at - Duration::nanoseconds(i64::from(at.nanosecond()));
        Ok(Self {
            text: Timestamp::try_from(at)?.document_text(),
            at,
        })
    }

    /// A given field value: RFC 3339 text (the one rule, [`Timestamp`]'s),
    /// kept as written.
    pub(crate) fn given(text: &str) -> Result<Self, TimestampParseError> {
        let at = text.parse::<Timestamp>()?.to_offset_date_time();
        Ok(Self {
            text: text.to_owned(),
            at,
        })
    }
}

#[cfg(test)]
mod tests {
    use time::{Duration, OffsetDateTime, UtcOffset};

    use super::Stamp;

    #[test]
    fn canonical_text_has_whole_seconds_in_utc() {
        // 2026-12-03T09:04:05.678Z, seen from +01:00.
        let instant = OffsetDateTime::from_unix_timestamp(1_796_288_645).unwrap();
        let local = (instant + Duration::milliseconds(678))
            .to_offset(UtcOffset::from_hms(1, 0, 0).unwrap());
        let stamp = Stamp::canonical(local).unwrap();
        assert_eq!(stamp.text, "2026-12-03T09:04:05Z");
        assert_eq!(stamp.at, instant);
    }

    #[test]
    fn given_text_is_kept_and_must_be_rfc3339() {
        let stamp = Stamp::given("2020-01-02T03:04:05.123Z").unwrap();
        assert_eq!(stamp.text, "2020-01-02T03:04:05.123Z");
        assert!(Stamp::given("yesterday").is_err());
    }
}
