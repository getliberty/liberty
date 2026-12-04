//! Datetimes: an instant in UTC with millisecond precision.
//!
//! Parsing accepts exactly the RFC 3339 profile groq-js accepts
//! (`YYYY-MM-DDTHH:MM:SS[.fraction](Z|±HH:MM)`); the fraction is truncated to
//! milliseconds. Unlike a JavaScript `Date`, calendar fields are validated
//! strictly ("only valid date/time combinations can be represented", GROQ spec
//! §Datetime), and the representable range is the RFC 3339 range, years
//! `0000` to `9999` in UTC.

use std::fmt;

use liberty_core::Timestamp;

use super::parse::Fields;

const MS_PER_SECOND: i64 = 1_000;
const MS_PER_DAY: i64 = 86_400_000;

/// An instant in UTC, stored as milliseconds since the Unix epoch.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DateTime {
    millis: i64,
}

impl DateTime {
    /// `1970-01-01T00:00:00Z`.
    pub const EPOCH: Self = Self { millis: 0 };

    /// Parses an RFC 3339 timestamp; `None` when the text is not one or names
    /// an impossible date or time.
    pub fn parse(text: &str) -> Option<Self> {
        let fields = Fields::parse(text.as_bytes())?;
        let days = days_from_civil(fields.year, fields.month, fields.day);
        let seconds_of_day = fields.hour * 3_600 + fields.minute * 60 + fields.second;
        let millis = days * MS_PER_DAY + seconds_of_day * MS_PER_SECOND + fields.millis
            - fields.offset_minutes * 60 * MS_PER_SECOND;
        Self::from_millis(millis)
    }

    /// The instant `millis` milliseconds after the Unix epoch, if it lies in
    /// the representable range.
    pub fn from_millis(millis: i64) -> Option<Self> {
        (min_millis()..=max_millis())
            .contains(&millis)
            .then_some(Self { millis })
    }

    /// Milliseconds since the Unix epoch.
    pub fn millis(self) -> i64 {
        self.millis
    }

    /// This instant moved by `seconds` (which may be fractional or negative).
    ///
    /// Like JavaScript's `Date#setTime`, sub-millisecond parts are truncated
    /// towards zero. `None` when the result leaves the representable range.
    pub fn add_seconds(self, seconds: f64) -> Option<Self> {
        // Exact for every in-range millis value (|millis| < 2^53).
        #[expect(clippy::cast_precision_loss, reason = "in-range millis fit in 53 bits")]
        let moved = (self.millis as f64 + seconds * 1_000.0).trunc();
        if !moved.is_finite() || moved.abs() > 1e15 {
            return None;
        }
        #[expect(
            clippy::cast_possible_truncation,
            reason = "bounded and integral above"
        )]
        let millis = moved as i64;
        Self::from_millis(millis)
    }

    /// The signed distance `self - other`, in seconds.
    pub fn seconds_since(self, other: Self) -> f64 {
        #[expect(
            clippy::cast_precision_loss,
            reason = "in-range differences fit in 53 bits"
        )]
        let diff = (self.millis - other.millis) as f64;
        diff / 1_000.0
    }

    /// Splits this instant into UTC civil components:
    /// `(year, month, day, hour, minute, second, millis)`.
    fn civil_parts(self) -> (i64, i64, i64, i64, i64, i64, i64) {
        let days = self.millis.div_euclid(MS_PER_DAY);
        let ms_of_day = self.millis.rem_euclid(MS_PER_DAY);
        let (year, month, day) = civil_from_days(days);
        let seconds = ms_of_day / MS_PER_SECOND;
        (
            year,
            month,
            day,
            seconds / 3_600,
            seconds / 60 % 60,
            seconds % 60,
            ms_of_day % MS_PER_SECOND,
        )
    }

    /// Writes `YYYY-MM-DD<separator>hh:mm:ss` in UTC, then calls `fraction`
    /// with the milliseconds when they are not zero.
    pub(in crate::value) fn write_civil<W: fmt::Write>(
        self,
        f: &mut W,
        separator: char,
        fraction: impl FnOnce(&mut W, i64) -> fmt::Result,
    ) -> fmt::Result {
        let (year, month, day, hour, minute, second, millis) = self.civil_parts();
        write!(
            f,
            "{year:04}-{month:02}-{day:02}{separator}{hour:02}:{minute:02}:{second:02}",
        )?;
        match millis {
            0 => Ok(()),
            millis => fraction(f, millis),
        }
    }

    /// Formats as RFC 3339 in UTC (`YYYY-MM-DDTHH:MM:SS[.mmm]Z`) into `buf`
    /// with zero allocation (`O(1)`).
    pub(crate) fn format_rfc3339(self, buf: &mut [u8; 24]) -> &str {
        let (year, month, day, hour, minute, second, millis) = self.civil_parts();
        let d = |n: i64| {
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "every civil component digit is in 0..=9"
            )]
            let digit = n as u8;
            b'0' + digit
        };
        buf[0] = d(year / 1_000);
        buf[1] = d(year / 100 % 10);
        buf[2] = d(year / 10 % 10);
        buf[3] = d(year % 10);
        buf[4] = b'-';
        buf[5] = d(month / 10);
        buf[6] = d(month % 10);
        buf[7] = b'-';
        buf[8] = d(day / 10);
        buf[9] = d(day % 10);
        buf[10] = b'T';
        buf[11] = d(hour / 10);
        buf[12] = d(hour % 10);
        buf[13] = b':';
        buf[14] = d(minute / 10);
        buf[15] = d(minute % 10);
        buf[16] = b':';
        buf[17] = d(second / 10);
        buf[18] = d(second % 10);
        let len = if millis == 0 {
            buf[19] = b'Z';
            20
        } else {
            buf[19] = b'.';
            buf[20] = d(millis / 100);
            buf[21] = d(millis / 10 % 10);
            buf[22] = d(millis % 10);
            buf[23] = b'Z';
            24
        };
        std::str::from_utf8(&buf[..len])
            .unwrap_or_else(|error| unreachable!("ASCII RFC 3339 buffer is valid UTF-8: {error}"))
    }

    /// Exact byte length of [`Self::format_rfc3339`] (`20` or `24`).
    pub(crate) fn rfc3339_len(self) -> usize {
        if self.millis.rem_euclid(MS_PER_SECOND) == 0 {
            20
        } else {
            24
        }
    }
}

/// A [`Timestamp`] truncated to whole milliseconds (towards the past).
/// Total: both span the years 0000..=9999 in UTC.
impl From<Timestamp> for DateTime {
    fn from(at: Timestamp) -> Self {
        Self {
            millis: at.micros().div_euclid(1_000),
        }
    }
}

/// RFC 3339 with the fraction omitted when the milliseconds are zero and
/// three digits otherwise, always in UTC (`Z`).
impl fmt::Display for DateTime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut buf = [0_u8; 24];
        f.write_str(self.format_rfc3339(&mut buf))
    }
}

/// Days since 1970-01-01 of a proleptic Gregorian date (Howard Hinnant's
/// `days_from_civil`).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let month_index = (month + 9) % 12;
    let day_of_year = (153 * month_index + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// The inverse of [`days_from_civil`]: `(year, month, day)`.
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let days = days + 719_468;
    let era = days.div_euclid(146_097);
    let day_of_era = days - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

fn min_millis() -> i64 {
    days_from_civil(0, 1, 1) * MS_PER_DAY
}

fn max_millis() -> i64 {
    days_from_civil(10_000, 1, 1) * MS_PER_DAY - 1
}

#[cfg(test)]
mod tests {
    use liberty_core::Timestamp;

    use super::{DateTime, civil_from_days, days_from_civil, max_millis, min_millis};

    fn parse(text: &str) -> DateTime {
        DateTime::parse(text).unwrap_or_else(|| panic!("{text} should parse"))
    }

    #[test]
    fn parses_and_formats_utc() {
        assert_eq!(
            parse("2002-10-02T12:34:56Z").to_string(),
            "2002-10-02T12:34:56Z"
        );
        assert_eq!(
            parse("2002-10-02T12:34:56.001Z").to_string(),
            "2002-10-02T12:34:56.001Z"
        );
        assert_eq!(parse("1970-01-01T00:00:00Z").millis(), 0);
    }

    #[test]
    fn a_timestamp_is_truncated_to_milliseconds_towards_the_past() {
        let at = |micros| DateTime::from(Timestamp::from_micros(micros).unwrap());
        assert_eq!(at(1_796_288_645_678_901).millis(), 1_796_288_645_678);
        assert_eq!(at(-1).millis(), -1);
        assert_eq!(at(-62_167_219_200_000_000).millis(), min_millis());
        assert_eq!(at(253_402_300_799_999_999).millis(), max_millis());
    }

    #[test]
    fn applies_offsets() {
        assert_eq!(
            parse("2002-10-02T12:34:56+01:00").to_string(),
            "2002-10-02T11:34:56Z"
        );
        assert_eq!(
            parse("2002-10-02T12:34:56+00:00").to_string(),
            "2002-10-02T12:34:56Z"
        );
        assert_eq!(
            parse("2020-01-01T00:00:00-05:30").to_string(),
            "2020-01-01T05:30:00Z"
        );
        assert_eq!(
            parse("2020-01-01T13:00:00+01:00"),
            parse("2020-01-01T12:00:00Z")
        );
    }

    #[test]
    fn fractions_are_padded_and_truncated_to_millis() {
        assert_eq!(
            parse("1985-04-12T23:20:50.52Z").to_string(),
            "1985-04-12T23:20:50.520Z"
        );
        assert_eq!(parse("2020-01-01T00:00:00.1Z").millis() % 1_000, 100);
        assert_eq!(parse("2020-01-01T00:00:00.9999Z").millis() % 1_000, 999);
        assert_eq!(
            parse("2020-01-01T00:00:00.123456789Z").millis() % 1_000,
            123
        );
        assert_eq!(
            parse("2020-01-01T00:00:00.000Z").to_string(),
            "2020-01-01T00:00:00Z"
        );
    }

    #[test]
    fn rejects_other_shapes() {
        for text in [
            "2002-10-02 12:34:56Z",
            "2002-10-02T12:34:56",
            "2002-10-02t12:34:56Z",
            "2002-10-02T12:34:56z",
            "2002-10-02T12:34Z",
            "2002-10-02T12:34:56.Z",
            "02-10-02T12:34:56Z",
            "2002-10-02T12:34:56+0100",
            "2002-10-02T12:34:56Z ",
            "２002-10-02T12:34:56Z",
            "",
        ] {
            assert_eq!(DateTime::parse(text), None, "{text}");
        }
    }

    #[test]
    fn rejects_impossible_dates_and_times() {
        for text in [
            "2020-13-01T00:00:00Z",
            "2020-00-01T00:00:00Z",
            "2020-01-00T00:00:00Z",
            "2020-02-30T00:00:00Z",
            "2021-02-29T00:00:00Z",
            "2020-04-31T00:00:00Z",
            "2020-01-01T24:00:00Z",
            "2020-01-01T23:60:00Z",
            "2020-01-01T23:59:60Z",
            "2020-01-01T00:00:00+24:00",
            "2020-01-01T00:00:00-00:60",
            "0000-01-01T00:00:00+01:00",
        ] {
            assert_eq!(DateTime::parse(text), None, "{text}");
        }
        assert!(DateTime::parse("2020-02-29T00:00:00Z").is_some());
        assert!(DateTime::parse("2000-02-29T00:00:00Z").is_some());
        assert_eq!(DateTime::parse("1900-02-29T00:00:00Z"), None);
    }

    #[test]
    fn covers_years_zero_to_9999() {
        assert_eq!(parse("0000-01-01T00:00:00Z").millis(), -62_167_219_200_000);
        assert_eq!(
            parse("9999-12-31T23:59:59.999Z").millis(),
            253_402_300_799_999
        );
        assert_eq!(
            parse("9999-12-31T23:59:59.999+00:00").to_string(),
            "9999-12-31T23:59:59.999Z"
        );
        assert_eq!(DateTime::parse("9999-12-31T23:59:59-01:00"), None);
        assert_eq!(
            parse("1900-01-01T00:00:00Z").to_string(),
            "1900-01-01T00:00:00Z"
        );
    }

    #[test]
    fn adds_seconds_like_javascript_set_time() {
        let base = parse("2006-01-02T15:04:08Z");
        assert_eq!(
            base.add_seconds(1.0).map(|d| d.to_string()).as_deref(),
            Some("2006-01-02T15:04:09Z")
        );
        assert_eq!(
            base.add_seconds(-1.0).map(|d| d.to_string()).as_deref(),
            Some("2006-01-02T15:04:07Z")
        );
        assert_eq!(base.add_seconds(0.0), Some(base));
        assert_eq!(
            base.add_seconds(0.0017).map(DateTime::millis),
            Some(base.millis() + 1)
        );
        assert_eq!(
            base.add_seconds(-0.0017).map(DateTime::millis),
            Some(base.millis() - 2) // the total is truncated, as in JS
        );
        assert_eq!(base.add_seconds(86_400.0 * 366.0 * 10_000.0), None);
        assert_eq!(base.add_seconds(f64::MAX), None);
    }

    #[test]
    fn differences_are_in_seconds() {
        let later = parse("2006-01-02T15:04:08Z");
        let earlier = parse("2006-01-02T15:04:07.5Z");
        assert!((later.seconds_since(earlier) - 0.5).abs() < f64::EPSILON);
        assert!((earlier.seconds_since(later) + 0.5).abs() < f64::EPSILON);
    }

    #[test]
    fn civil_conversion_round_trips() {
        for days in (-800_000..3_000_000).step_by(997) {
            let (y, m, d) = civil_from_days(days);
            assert_eq!(days_from_civil(y, m, d), days);
        }
    }
}
