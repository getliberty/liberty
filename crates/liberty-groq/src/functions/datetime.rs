//! The `dateTime::` namespace (groq-js `functions/dateTime.ts`) and the
//! text form of global `now()`.

use super::{Call, Library};
use crate::Error;
use crate::eval::Evaluator;
use crate::source::DocumentSource;
use crate::value::{DateTime, Value};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DateTimeFunc {
    Now,
}

pub(crate) struct DateTimeLib;

impl Library for DateTimeLib {
    type Func = DateTimeFunc;

    fn call<S: DocumentSource + ?Sized>(
        func: Self::Func,
        _call: &Call<'_, '_>,
        ev: &mut Evaluator<'_, S>,
    ) -> Result<Value, Error> {
        match func {
            // groq-js `dateTime.ts:6-8`: the evaluation's instant as a datetime.
            DateTimeFunc::Now => Ok(Value::DateTime(ev.context().now)),
        }
    }
}

/// JavaScript `Date#toISOString`, which global `now()` returns (groq-js
/// `global.ts:180-182`): unlike a datetime's own text form, the
/// milliseconds are always written (`2024-01-02T03:04:05.000Z`).
pub(crate) fn iso_string(instant: DateTime) -> String {
    let mut text = instant.to_string();
    if instant.millis().rem_euclid(1_000) == 0 {
        // `…:SSZ` → `…:SS.000Z`; the datetime range keeps four-digit years.
        text.insert_str(text.len() - 1, ".000");
    }
    text
}

#[cfg(test)]
mod tests {
    use super::iso_string;
    use crate::value::DateTime;

    fn iso(text: &str) -> Option<String> {
        DateTime::parse(text).map(iso_string)
    }

    #[test]
    fn always_writes_milliseconds() {
        assert_eq!(
            iso("2024-01-02T03:04:05Z").as_deref(),
            Some("2024-01-02T03:04:05.000Z")
        );
        assert_eq!(
            iso("2024-01-02T03:04:05.07Z").as_deref(),
            Some("2024-01-02T03:04:05.070Z")
        );
        assert_eq!(
            iso("1969-12-31T23:59:59Z").as_deref(),
            Some("1969-12-31T23:59:59.000Z")
        );
        assert_eq!(iso_string(DateTime::EPOCH), "1970-01-01T00:00:00.000Z");
    }
}
