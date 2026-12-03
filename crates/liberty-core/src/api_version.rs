//! The `/v<apiVersion>` path segment.

use std::fmt;
use std::str::FromStr;

use serde_with::{DeserializeFromStr, SerializeDisplay};
use time::{Date, Month};

/// A Sanity API version as it appears in request paths.
///
/// Versions are ordered `V1 < Dated (by date) < Experimental`.
/// Version-gated behaviour is a row of the policy table, asked through
/// [`crate::Policy::applies`]; code does not compare versions itself.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, SerializeDisplay, DeserializeFromStr,
)]
pub enum ApiVersion {
    /// `v1`, the legacy version.
    V1,
    /// `v2021-06-07`, a calendar-dated version. Variant order matters: the
    /// derived `Ord` puts it between `V1` and `Experimental`, by date.
    Dated(ApiDate),
    /// `vX`, the experimental version: newer than every dated one.
    Experimental,
}

/// The date of a dated API version: a real calendar date with a four-digit
/// year, so every value prints back as `YYYY-MM-DD`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ApiDate(Date);

impl ApiDate {
    /// The date, if `year`/`month`/`day` is a real date with a four-digit year.
    pub const fn new(year: u16, month: u8, day: u8) -> Option<Self> {
        if year < 1000 || year > 9999 || month < 1 || month > 12 {
            return None;
        }
        // `December.nth_next(m)` is month `m` (1 to 12), in const context.
        // `Result::ok` is not const yet: an out-of-range day is `None`.
        if let Ok(date) =
            Date::from_calendar_date(year as i32, Month::December.nth_next(month), day)
        {
            return Some(Self(date));
        }
        None
    }

    /// The calendar date.
    pub fn date(self) -> Date {
        self.0
    }
}

impl ApiVersion {
    /// The dated version `vYYYY-MM-DD`, if that is a real date. A
    /// compile-time table writes [`api_version!`](crate::api_version) instead.
    pub const fn dated(year: u16, month: u8, day: u8) -> Option<Self> {
        match ApiDate::new(year, month, day) {
            Some(date) => Some(Self::Dated(date)),
            None => None,
        }
    }
}

/// The dated version `vYYYY-MM-DD` of a compile-time table (the policy rows,
/// the management catalog's CLI versions): `api_version!(2025, 5, 14)`. A
/// year that is not four digits or a date that does not exist fails the
/// build:
///
/// ```compile_fail
/// let leap_day_of_a_common_year = liberty_core::api_version!(2023, 2, 29);
/// ```
#[macro_export]
macro_rules! api_version {
    ($year:literal, $month:literal, $day:literal) => {
        const {
            match $crate::ApiVersion::dated($year, $month, $day) {
                Some(version) => version,
                None => panic!("API versions are real dates with four-digit years"),
            }
        }
    };
}

/// What follows `v` in [`ApiVersion::V1`] and [`ApiVersion::Experimental`].
const V1: &str = "1";
const EXPERIMENTAL: &str = "X";

/// The digits of a dated version's year, month and day.
const DATE_DIGITS: [usize; 3] = [4, 2, 2];

/// The longest text of an [`ApiVersion`]: `vYYYY-MM-DD`.
#[cfg(feature = "schemars")]
pub(crate) const MAX_LEN: usize = 1 + DATE_DIGITS[0] + 1 + DATE_DIGITS[1] + 1 + DATE_DIGITS[2];

/// The JSON Schema pattern of every text [`ApiVersion`] parses (with dates
/// that do not exist, such as `v2021-02-31`, which it refuses).
#[cfg(feature = "schemars")]
pub(crate) fn schema_pattern() -> String {
    let [year, month, day] = DATE_DIGITS;
    format!("^v(?:{V1}|{EXPERIMENTAL}|[0-9]{{{year}}}-[0-9]{{{month}}}-[0-9]{{{day}}})$")
}

/// Why a path segment is not a valid [`ApiVersion`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("invalid API version {0:?}: expected v1, vX or vYYYY-MM-DD")]
pub struct ApiVersionError(String);

impl FromStr for ApiVersion {
    type Err = ApiVersionError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let invalid = || ApiVersionError(s.to_owned());
        match s.strip_prefix('v').ok_or_else(invalid)? {
            V1 => Ok(Self::V1),
            EXPERIMENTAL => Ok(Self::Experimental),
            date => parse_date(date).ok_or_else(invalid),
        }
    }
}

fn parse_date(s: &str) -> Option<ApiVersion> {
    let mut parts = s.split('-');
    let (year, month, day) = (parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some() || [year.len(), month.len(), day.len()] != DATE_DIGITS {
        return None;
    }
    let all_digits = |part: &str| part.bytes().all(|b| b.is_ascii_digit());
    if !(all_digits(year) && all_digits(month) && all_digits(day)) {
        return None;
    }
    // Real calendar validation: `v2021-02-31` is not a date.
    ApiVersion::dated(year.parse().ok()?, month.parse().ok()?, day.parse().ok()?)
}

impl fmt::Display for ApiDate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (year, month, day) = (self.0.year(), u8::from(self.0.month()), self.0.day());
        write!(f, "{year:04}-{month:02}-{day:02}")
    }
}

impl fmt::Display for ApiVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::V1 => write!(f, "v{V1}"),
            Self::Experimental => write!(f, "v{EXPERIMENTAL}"),
            Self::Dated(date) => write!(f, "v{date}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn api_version_parses_known_shapes() {
        assert_eq!("v1".parse(), Ok(ApiVersion::V1));
        assert_eq!("vX".parse(), Ok(ApiVersion::Experimental));
        assert_eq!("v2021-06-07".parse().ok(), ApiVersion::dated(2021, 6, 7));
        assert!(ApiVersion::dated(2021, 6, 7).is_some());
    }

    #[test]
    fn api_date_rejects_impossible_dates_and_short_years() {
        assert_eq!(ApiDate::new(2021, 2, 31), None);
        assert_eq!(ApiDate::new(2021, 13, 1), None);
        assert_eq!(ApiDate::new(999, 1, 1), None);
        assert!(ApiDate::new(2024, 2, 29).is_some());
    }

    #[test]
    fn table_versions_are_the_parsed_ones() {
        assert_eq!("v2025-05-14".parse(), Ok(crate::api_version!(2025, 5, 14)));
        assert_eq!("v2024-02-29".parse(), Ok(crate::api_version!(2024, 2, 29)));
        assert_eq!("v2021-01-01".parse(), Ok(crate::api_version!(2021, 1, 1)));
        assert_eq!("v2021-12-31".parse(), Ok(crate::api_version!(2021, 12, 31)));
    }

    #[test]
    fn api_version_round_trips_through_display() {
        for text in ["v1", "vX", "v2025-02-19", "v2024-02-29"] {
            assert_eq!(text.parse::<ApiVersion>().unwrap().to_string(), text);
        }
    }

    #[test]
    fn api_version_rejects_garbage() {
        let garbage = [
            "",
            "v",
            "1",
            "x",
            "vx",
            "v2",
            "v2021",
            "v2021-13-01",
            "v2021-06-32",
            "v2021-02-31",
            "v2023-02-29",
            "v2021-00-10",
            "v0999-01-01",
            "v2021-6-7",
            "v2021-06-07-1",
            "v+021-06-07",
            "health",
        ];
        for text in garbage {
            assert!(
                text.parse::<ApiVersion>().is_err(),
                "{text:?} should be rejected"
            );
        }
    }

    #[test]
    fn api_version_orders_v1_then_dates_then_experimental() {
        let parse = |text: &str| text.parse::<ApiVersion>().unwrap();
        let ordered = [
            parse("v1"),
            parse("v2021-06-07"),
            parse("v2021-12-15"),
            parse("v2025-02-19"),
            parse("vX"),
        ];
        assert!(ordered.windows(2).all(|pair| pair[0] < pair[1]));
    }

    #[test]
    fn api_version_serializes_as_its_path_segment() {
        let version: ApiVersion = serde_json::from_str("\"v2021-06-07\"").unwrap();
        assert_eq!(serde_json::to_string(&version).unwrap(), "\"v2021-06-07\"");
        assert!(serde_json::from_str::<ApiVersion>("\"v2\"").is_err());
    }
}
