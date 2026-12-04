//! The one mapping from a [`Value`] to JSON (`impl Serialize`), written
//! straight to text (code audit row 40), and the byte-capped writer that
//! bounds a result (SEC-1).
//!
//! [`Value::to_json`] builds a `serde_json::Value` through the same
//! mapping, for tests and tools. [`Value::to_json_bytes`] stops at a
//! byte budget: a value that holds one string N times costs N times its
//! length, checked before each write, so the buffer never grows past the
//! budget whatever the value shares. It also stops at the caller's
//! [`Deadline`], polled every [`DEADLINE_POLL_WRITES`] writes.

use std::io;

use serde::ser::{Serialize, Serializer};

use liberty_value::JsFormatter;

use super::Value;
use crate::{Deadline, Error, Invariant, LimitExceeded};

/// Writes between two deadline polls while serialising. Every value makes
/// at least one write (a scalar, or a container's opening bracket), so at
/// most this many values pass between polls: 1,024 writes are some tens of
/// microseconds of serialising, so a request past its deadline stops that
/// soon after it, while a poll (an atomic load and a clock read, tens of
/// nanoseconds) costs well under 1 % of the work between two.
const DEADLINE_POLL_WRITES: u32 = 1_024;

/// Numbers by the document value's one mapping (`liberty_value`):
/// integral numbers within the safe-integer range as integers (`3`, not
/// `3.0`; negative zero as `0`), others as `f64`, which
/// [`JsFormatter`] writes as `JSON.stringify` does. Datetimes as RFC 3339
/// strings, paths as their pattern text.
impl Serialize for Value {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Null => serializer.serialize_unit(),
            Self::Bool(b) => serializer.serialize_bool(*b),
            Self::Number(n) => liberty_value::Value::Number(*n).serialize(serializer),
            Self::String(text) => serializer.serialize_str(text),
            Self::Array(items) => serializer.collect_seq(items.iter()),
            Self::Object(attributes) => serializer.collect_map(
                attributes
                    .iter()
                    .map(|(name, value)| (name.as_str(), value)),
            ),
            Self::DateTime(instant) => serializer.collect_str(instant),
            Self::Path(pattern) => serializer.collect_str(pattern),
        }
    }
}

impl Value {
    /// This value as JSON text, byte for byte as `JSON.stringify` writes
    /// it ([`JsFormatter`]), at most `max_bytes` long; longer text is
    /// [`LimitExceeded::OutputBytes`], found before the buffer grows past
    /// `max_bytes`. Stops with [`LimitExceeded::Deadline`] once `deadline`
    /// has expired (polled every [`DEADLINE_POLL_WRITES`] writes).
    /// `O(output)` time, at most `max_bytes` (and the buffer's doubling)
    /// of memory.
    pub fn to_json_bytes(
        &self,
        max_bytes: u64,
        deadline: Option<&dyn Deadline>,
    ) -> Result<Vec<u8>, Error> {
        let mut out = Capped {
            bytes: Vec::new(),
            room: max_bytes,
            limit: clamp_to_usize(max_bytes),
            deadline,
            until_poll: DEADLINE_POLL_WRITES,
            stopped: None,
        };
        // The writer's refusals are the only errors a `Value` can cause;
        // any other is an engine bug, reported as one.
        let mut serializer = serde_json::Serializer::with_formatter(&mut out, JsFormatter);
        self.serialize(&mut serializer)
            .map_err(|error| match out.stopped {
                Some(Stop::Bytes) => Error::Limit(LimitExceeded::OutputBytes { limit: max_bytes }),
                Some(Stop::Deadline) => Error::Limit(LimitExceeded::Deadline),
                None => Error::Internal {
                    invariant: Invariant::JsonSerialisation(error.to_string()),
                    span: 0..0,
                },
            })?;
        Ok(out.bytes)
    }
}

/// `bytes` as a capacity: a budget past the address space bounds nothing
/// more than the address space does.
fn clamp_to_usize(bytes: u64) -> usize {
    #[expect(
        clippy::cast_possible_truncation,
        reason = "clamped to usize::MAX first"
    )]
    let clamped = bytes.min(usize::MAX as u64) as usize;
    clamped
}

/// Why [`Capped`] refused a write.
#[derive(Clone, Copy)]
enum Stop {
    /// Past the byte budget.
    Bytes,
    /// The deadline expired.
    Deadline,
}

/// A buffer that refuses a write past its budget, and never reserves past
/// it either: it grows by doubling, capped at the budget, so it holds at
/// most `limit` bytes and, while it grows, at most `limit` more. It also
/// refuses writes once `deadline` has expired.
struct Capped<'d> {
    bytes: Vec<u8>,
    /// Bytes still allowed.
    room: u64,
    /// The budget, as a capacity.
    limit: usize,
    deadline: Option<&'d dyn Deadline>,
    /// Writes until the next deadline poll.
    until_poll: u32,
    /// Why a write was refused (the only errors this writer makes).
    stopped: Option<Stop>,
}

impl Capped<'_> {
    /// Refuses the write for `why`.
    fn stop(&mut self, why: Stop) -> io::Error {
        self.stopped = Some(why);
        io::Error::other("serialisation stopped")
    }
}

impl io::Write for Capped<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.until_poll -= 1;
        if self.until_poll == 0 {
            self.until_poll = DEADLINE_POLL_WRITES;
            if self.deadline.is_some_and(Deadline::expired) {
                return Err(self.stop(Stop::Deadline));
            }
        }
        let Some(room) = self.room.checked_sub(buf.len() as u64) else {
            return Err(self.stop(Stop::Bytes));
        };
        self.room = room;
        let needed = self.bytes.len() + buf.len();
        if needed > self.bytes.capacity() {
            let doubled = self.bytes.capacity().saturating_mul(2);
            let grown = needed.max(doubled).min(self.limit);
            self.bytes.reserve_exact(grown - self.bytes.len());
        }
        self.bytes.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use crate::value::{DateTime, Value};
    use crate::{Deadline, Error, LimitExceeded};

    /// A deadline that has passed.
    struct Expired;

    impl Deadline for Expired {
        fn expired(&self) -> bool {
            true
        }
    }

    fn text(value: &Value) -> String {
        let bytes = value
            .to_json_bytes(u64::MAX, None)
            .unwrap_or_else(|e| panic!("{e}"));
        String::from_utf8(bytes).unwrap_or_else(|e| panic!("{e}"))
    }

    #[test]
    fn writes_numbers_datetimes_and_paths_as_javascript_would() {
        let instant = DateTime::parse("2020-01-01T13:00:00+01:00").map_or(Value::Null, Value::from);
        let value = Value::array(vec![
            instant,
            Value::path("a.**"),
            Value::number(3.0),
            Value::number(-0.0),
            Value::number(1e21),
            Value::number(0.1),
        ]);
        assert_eq!(
            text(&value),
            r#"["2020-01-01T12:00:00Z","a.**",3,0,1e+21,0.1]"#
        );
    }

    /// The exact text of `JSON.stringify` (Node 22): plain notation for
    /// decimal exponents −7..21, `e+`/`e-` beyond, no `.0` past 2^53.
    #[test]
    fn writes_every_number_as_json_stringify_does() {
        let cases: &[(f64, &str)] = &[
            (1e-6, "0.000001"),
            (-1e-6, "-0.000001"),
            (0.000_123, "0.000123"),
            (1e-7, "1e-7"),
            (1.23e-18, "1.23e-18"),
            (5e-324, "5e-324"),
            (1e16, "10000000000000000"),
            (1e17, "100000000000000000"),
            (1e20, "100000000000000000000"),
            (1e21, "1e+21"),
            (1.5e300, "1.5e+300"),
            (f64::MAX, "1.7976931348623157e+308"),
            (9_007_199_254_740_994.0, "9007199254740994"),
            (18_446_744_073_709_551_616.0, "18446744073709552000"),
            (-9_007_199_254_740_992.0, "-9007199254740992"),
            (-0.0, "0"),
            (123_456.789, "123456.789"),
        ];
        for &(n, expected) in cases {
            assert_eq!(text(&Value::number(n)), expected, "writing {n:e}");
        }
    }

    #[test]
    fn the_budget_is_exact() {
        let value = Value::from(json!({"a": [1, "two"]}));
        let length = text(&value).len() as u64;
        assert!(value.to_json_bytes(length, None).is_ok());
        assert!(matches!(
            value.to_json_bytes(length - 1, None),
            Err(Error::Limit(LimitExceeded::OutputBytes { limit })) if limit == length - 1
        ));
    }

    /// A result past its deadline stops within the poll interval of
    /// writes, not at its end: a value of a few writes finishes, one of
    /// many stops.
    #[test]
    fn serialising_stops_at_the_deadline() {
        let small = Value::from(json!([1, 2, 3]));
        assert!(small.to_json_bytes(u64::MAX, Some(&Expired)).is_ok());
        let large = Value::array(vec![Value::number(1.0); 10_000]);
        assert!(matches!(
            large.to_json_bytes(u64::MAX, Some(&Expired)),
            Err(Error::Limit(LimitExceeded::Deadline))
        ));
    }
}
