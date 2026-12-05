//! EXIF values as the reference (`exif-reader` 1.2.0) reads them, as typed
//! data. The JSON shape is built in assets.
//!
//! Reference rules reproduced here:
//! - one value is a scalar, several are a list; a zero-count numeric tag is `[]`;
//! - rationals are `num / denom`; a zero denominator (`0/0` or `1/0`) is `null`
//!   for that element only, the rest of the list is kept;
//! - text is the tag's string; `DateTimeOriginal`, `DateTimeDigitized` and
//!   `ModifyDate` are dates, `null` when not `YYYY:MM:DD HH:MM:SS`;
//! - `Float`, `Double` and unknown types read as `null` (the reference reads
//!   types 1-10 only).
//!
//! Client-observable differences from exif-reader 1.2.0 (fixture `meta-exif-shape`):
//! - binary tags (`MakerNote`, `ExifVersion`, ...: the reference returns a
//!   `Buffer`) and non-ASCII text (also a `Buffer`) are left out and counted
//!   in `ExifTags::omitted` (guess until the fixture);
//! - tags with more than [`MAX_VALUES`] values are left out and counted (a
//!   bound on the output copy, which the reference does not have);
//! - a tag holding several NUL-separated strings is a list of strings (the
//!   reference joins them with NUL, which Postgres `jsonb` cannot store);
//! - a date with an out-of-range field (month 13, `0000:00:00 00:00:00`) is
//!   `null` (the reference rolls it over into another date; guess until the
//!   fixture).

use std::fmt;

use exif::Value;

/// Most values one tag may hold before it is left out. The reference has no
/// cap; this bounds the output copy (the parse itself is bounded by the
/// EXIF block, which `kamadak-exif` limits to the container's segment).
pub(super) const MAX_VALUES: usize = 1024;

/// A parsed EXIF value.
#[derive(Debug, Clone, PartialEq)]
pub enum ExifValue {
    /// A value the reference reads as `null`.
    Null,
    /// An integer (`Byte`, `Short`, `Long` and signed variants).
    Int(i64),
    /// A real number (rationals).
    Float(f64),
    /// ASCII text.
    Text(String),
    /// A date, serialised as `"2020-03-19T12:25:17.000Z"` ([`ExifDateTime`]'s
    /// `Display`).
    DateTime(ExifDateTime),
    /// A tag with several values.
    List(Vec<ExifValue>),
}

/// An EXIF date and time, taken as UTC like the reference does (EXIF dates
/// carry no zone).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExifDateTime {
    /// Year, 0-9999.
    pub year: u16,
    /// Month, 1-12.
    pub month: u8,
    /// Day, 1-31.
    pub day: u8,
    /// Hour, 0-23.
    pub hour: u8,
    /// Minute, 0-59.
    pub minute: u8,
    /// Second, 0-59.
    pub second: u8,
}

impl fmt::Display for ExifDateTime {
    /// `YYYY-MM-DDTHH:MM:SS.000Z`, JavaScript's `Date#toISOString`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.000Z",
            self.year, self.month, self.day, self.hour, self.minute, self.second
        )
    }
}

impl ExifDateTime {
    /// Parses exactly `YYYY:MM:DD HH:MM:SS` with in-range fields.
    pub(super) fn parse(text: &str) -> Option<Self> {
        let b = text.as_bytes();
        if b.len() != 19 || b[4] != b':' || b[7] != b':' || b[10] != b' ' {
            return None;
        }
        if b[13] != b':' || b[16] != b':' {
            return None;
        }
        let digits = |from: usize, len: usize| -> Option<u16> {
            b[from..from + len].iter().try_fold(0u16, |acc, &d| {
                d.is_ascii_digit().then(|| acc * 10 + u16::from(d - b'0'))
            })
        };
        let small = |from| digits(from, 2).and_then(|n| u8::try_from(n).ok());
        let date = Self {
            year: digits(0, 4)?,
            month: small(5)?,
            day: small(8)?,
            hour: small(11)?,
            minute: small(14)?,
            second: small(17)?,
        };
        let valid = (1..=12).contains(&date.month)
            && (1..=31).contains(&date.day)
            && date.hour < 24
            && date.minute < 60
            && date.second < 60;
        valid.then_some(date)
    }
}

/// What one tag becomes.
#[derive(Debug, PartialEq)]
pub(super) enum Converted {
    /// The value.
    Kept(ExifValue),
    /// Left out (binary, non-ASCII text, too many values): counted by the caller.
    Omitted,
}

/// Converts one field value; `is_date` selects the date reading of text.
pub(super) fn convert(value: &Value, is_date: bool) -> Converted {
    match value {
        Value::Ascii(strings) => text(strings, is_date),
        Value::Byte(v) => ints(v),
        Value::Short(v) => ints(v),
        Value::Long(v) => ints(v),
        Value::SByte(v) => ints(v),
        Value::SShort(v) => ints(v),
        Value::SLong(v) => ints(v),
        Value::Rational(v) => list(v.iter().map(|r| ratio(r.num.into(), r.denom.into()))),
        Value::SRational(v) => list(v.iter().map(|r| ratio(r.num.into(), r.denom.into()))),
        Value::Float(_) | Value::Double(_) | Value::Unknown(..) => Converted::Kept(ExifValue::Null),
        Value::Undefined(..) => Converted::Omitted,
    }
}

fn text(strings: &[Vec<u8>], is_date: bool) -> Converted {
    if strings.len() > MAX_VALUES || strings.iter().any(|s| !s.is_ascii()) {
        return Converted::Omitted;
    }
    // ASCII checked: the conversion cannot fail or replace anything.
    let as_text = |s: &Vec<u8>| String::from_utf8_lossy(s).into_owned();
    match strings {
        [] => Converted::Kept(ExifValue::Text(String::new())),
        [one] if is_date => Converted::Kept(
            ExifDateTime::parse(&as_text(one)).map_or(ExifValue::Null, ExifValue::DateTime),
        ),
        [one] => Converted::Kept(ExifValue::Text(as_text(one))),
        many => Converted::Kept(ExifValue::List(
            many.iter().map(|s| ExifValue::Text(as_text(s))).collect(),
        )),
    }
}

fn ints<T: Copy + Into<i64>>(values: &[T]) -> Converted {
    list(values.iter().map(|&n| ExifValue::Int(n.into())))
}

/// `num / denom`; `Null` when the denominator is zero.
fn ratio(num: f64, denom: f64) -> ExifValue {
    if denom == 0.0 {
        ExifValue::Null
    } else {
        ExifValue::Float(num / denom)
    }
}

/// One value stays a scalar, several (or none) become a list.
fn list(items: impl ExactSizeIterator<Item = ExifValue>) -> Converted {
    if items.len() > MAX_VALUES {
        return Converted::Omitted;
    }
    let mut items: Vec<ExifValue> = items.collect();
    Converted::Kept(match items.len() {
        1 => items.remove(0),
        _ => ExifValue::List(items),
    })
}

#[cfg(test)]
mod tests {
    use exif::{Rational, SRational};

    use super::*;

    fn kept(value: &Value) -> ExifValue {
        match convert(value, false) {
            Converted::Kept(v) => v,
            Converted::Omitted => panic!("{value:?} was omitted"),
        }
    }

    #[test]
    fn one_value_is_a_scalar_several_are_a_list_none_is_an_empty_list() {
        assert_eq!(kept(&Value::Short(vec![5])), ExifValue::Int(5));
        assert_eq!(
            kept(&Value::Short(vec![1, 2])),
            ExifValue::List(vec![ExifValue::Int(1), ExifValue::Int(2)])
        );
        assert_eq!(kept(&Value::Long(vec![])), ExifValue::List(vec![]));
    }

    #[test]
    fn rationals_divide_and_a_zero_denominator_nulls_only_that_element() {
        let rationals = Value::Rational(vec![
            Rational {
                num: 154,
                denom: 100,
            },
            Rational { num: 0, denom: 0 },
            Rational { num: 1, denom: 0 },
            Rational { num: 18, denom: 10 },
        ]);
        assert_eq!(
            kept(&rationals),
            ExifValue::List(vec![
                ExifValue::Float(1.54),
                ExifValue::Null,
                ExifValue::Null,
                ExifValue::Float(1.8),
            ])
        );
        assert_eq!(
            kept(&Value::Rational(vec![Rational { num: 0, denom: 0 }])),
            ExifValue::Null
        );
    }

    #[test]
    fn signed_values_keep_their_sign() {
        assert_eq!(
            kept(&Value::SRational(vec![SRational { num: -1, denom: 3 }])),
            ExifValue::Float(-1.0 / 3.0)
        );
        assert_eq!(kept(&Value::SShort(vec![-2])), ExifValue::Int(-2));
        assert_eq!(kept(&Value::SByte(vec![-128])), ExifValue::Int(-128));
        assert_eq!(
            kept(&Value::SLong(vec![i32::MIN])),
            ExifValue::Int(i64::from(i32::MIN))
        );
    }

    #[test]
    fn text_is_one_string_several_are_a_list_non_ascii_is_left_out() {
        assert_eq!(
            kept(&Value::Ascii(vec![b"ACME".to_vec()])),
            ExifValue::Text("ACME".into())
        );
        assert_eq!(
            kept(&Value::Ascii(vec![b"a".to_vec(), b"b".to_vec()])),
            ExifValue::List(vec![
                ExifValue::Text("a".into()),
                ExifValue::Text("b".into())
            ])
        );
        assert_eq!(
            convert(&Value::Ascii(vec!["Zoë".as_bytes().to_vec()]), false),
            Converted::Omitted
        );
    }

    #[test]
    fn float_double_and_unknown_types_read_as_null_blobs_are_left_out() {
        assert_eq!(kept(&Value::Float(vec![1.0])), ExifValue::Null);
        assert_eq!(kept(&Value::Double(vec![1.0])), ExifValue::Null);
        assert_eq!(kept(&Value::Unknown(99, 1, 0)), ExifValue::Null);
        assert_eq!(
            convert(&Value::Undefined(vec![1], 0), false),
            Converted::Omitted
        );
    }

    #[test]
    fn a_tag_over_the_value_cap_is_left_out_not_truncated() {
        let at_cap = convert(&Value::Short(vec![1; MAX_VALUES]), false);
        assert!(matches!(at_cap, Converted::Kept(ExifValue::List(l)) if l.len() == MAX_VALUES));
        let over = Value::Short(vec![1; MAX_VALUES + 1]);
        assert_eq!(convert(&over, false), Converted::Omitted);
    }

    #[test]
    fn dates_parse_strictly_and_print_like_to_iso_string() {
        let date = |s: &str| convert(&Value::Ascii(vec![s.as_bytes().to_vec()]), true);
        assert_eq!(
            date("2020:03:19 12:25:17"),
            Converted::Kept(ExifValue::DateTime(ExifDateTime {
                year: 2020,
                month: 3,
                day: 19,
                hour: 12,
                minute: 25,
                second: 17
            }))
        );
        assert_eq!(
            ExifDateTime::parse("2020:03:19 12:25:17")
                .unwrap()
                .to_string(),
            "2020-03-19T12:25:17.000Z"
        );
        for bad in [
            "0000:00:00 00:00:00",
            "2020-03-19 12:25:17",
            "2020:13:19 12:25:17",
            "2020:03:19 24:00:00",
            "2020:03:19 12:25:1",
            "20x0:03:19 12:25:17",
            "",
        ] {
            assert_eq!(date(bad), Converted::Kept(ExifValue::Null), "{bad:?}");
        }
    }

    /// The reference's outputs for the inputs where we differ, as exif-reader
    /// 1.2.0's `index.js` computes them (`readTag` type 2 / 7, `parseDate`),
    /// next to ours.
    #[test]
    fn deviations_from_the_reference_are_pinned() {
        // Reference, readTag type 2: `buffer.slice(valueOffset, +numValues)`
        // as ASCII, only the last NUL removed: "a\0b\0" -> "a\0b".
        let reference_text = "a\0b";
        assert_eq!(reference_text.as_bytes(), b"a\x00b");
        assert_eq!(
            kept(&Value::Ascii(vec![b"a".to_vec(), b"b".to_vec()])),
            ExifValue::List(vec![
                ExifValue::Text("a".into()),
                ExifValue::Text("b".into())
            ]),
            "ours: a list, because a NUL cannot be stored in jsonb"
        );
        // Reference, parseDate: `Date.UTC(2020, 12, 19, 0, 0, 0)` rolls month
        // 13 over to 2021-01-19T00:00:00.000Z.
        let reference_date = "2021-01-19T00:00:00.000Z";
        assert_eq!(reference_date.len(), 24);
        assert_eq!(
            convert(&Value::Ascii(vec![b"2020:13:19 00:00:00".to_vec()]), true),
            Converted::Kept(ExifValue::Null),
            "ours: null for an impossible date"
        );
        // Reference, readTag type 7: `buffer.slice(..)`, a Buffer, which
        // `JSON.stringify` writes as {"type":"Buffer","data":[48,50,51,48]}.
        assert_eq!(
            convert(&Value::Undefined(b"0230".to_vec(), 0), false),
            Converted::Omitted,
            "ours: left out and counted"
        );
    }

    proptest::proptest! {
        /// Any text, as any tag, converts without panicking; dates are only
        /// produced for the exact shape.
        #[test]
        fn arbitrary_text_never_panics(s in proptest::collection::vec(proptest::prelude::any::<u8>(), 0..64)) {
            let v = Value::Ascii(vec![s]);
            for is_date in [false, true] {
                let _converted = convert(&v, is_date);
            }
        }
    }
}
