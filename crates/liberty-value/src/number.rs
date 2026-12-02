//! JavaScript numbers: the safe-integer range and number text. The one
//! home of both for every crate (groq, mendoza, mutate, store, api).

/// `Number.MAX_SAFE_INTEGER`: 2^53 − 1, the largest integer a double holds
/// exactly together with all smaller ones.
pub const MAX_SAFE_INTEGER: i64 = (1 << 53) - 1;

/// [`MAX_SAFE_INTEGER`] as a double.
#[expect(
    clippy::cast_precision_loss,
    reason = "2^53 − 1 is exactly representable as a double"
)]
const MAX_SAFE_DOUBLE: f64 = MAX_SAFE_INTEGER as f64;

/// `n` as an integer if it is integral and within ±[`MAX_SAFE_INTEGER`]
/// (`Number.isSafeInteger`); `-0` is `0`. O(1).
pub fn safe_integer(n: f64) -> Option<i64> {
    if n.fract() == 0.0 && n.abs() <= MAX_SAFE_DOUBLE {
        #[expect(
            clippy::cast_possible_truncation,
            reason = "integral and within ±2^53, so exact"
        )]
        return Some(n as i64);
    }
    None
}

/// Writes numbers as JavaScript does, into buffers it reuses: keep one per
/// document or operation, so formatting allocates nothing. O(1) per
/// number.
///
/// Safe integers (most numbers in documents) take the integer formatter,
/// which is faster and writes the same text as the float one.
#[derive(Default)]
pub struct NumberText {
    float: ryu_js::Buffer,
    integer: itoa::Buffer,
}

impl NumberText {
    /// A formatter with empty buffers.
    pub fn new() -> Self {
        Self::default()
    }

    /// `n` as `JSON.stringify` writes it: shortest round-trip digits,
    /// `1e+21` and `1e-7` style exponents, `0` for `-0`, and `null` for
    /// non-finite numbers.
    pub fn json(&mut self, n: f64) -> &str {
        if n.is_finite() {
            self.string(n)
        } else {
            "null"
        }
    }

    /// `n` as `String(n)` writes it (ECMAScript `Number::toString`): the
    /// same text as [`NumberText::json`] for finite numbers, and `NaN`,
    /// `Infinity` or `-Infinity` otherwise.
    pub fn string(&mut self, n: f64) -> &str {
        match safe_integer(n) {
            Some(integer) => self.integer.format(integer),
            None => self.float.format(n),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{MAX_SAFE_INTEGER, NumberText, safe_integer};

    #[test]
    fn safe_integers_end_at_two_to_the_53_minus_one() {
        assert_eq!(MAX_SAFE_INTEGER, 9_007_199_254_740_991);
        assert_eq!(
            safe_integer(9_007_199_254_740_991.0),
            Some(MAX_SAFE_INTEGER)
        );
        assert_eq!(
            safe_integer(-9_007_199_254_740_991.0),
            Some(-MAX_SAFE_INTEGER)
        );
        assert_eq!(safe_integer(9_007_199_254_740_992.0), None);
        assert_eq!(safe_integer(-0.0), Some(0));
        assert_eq!(safe_integer(1.5), None);
        assert_eq!(safe_integer(f64::NAN), None);
        assert_eq!(safe_integer(f64::INFINITY), None);
    }

    #[test]
    fn string_writes_non_finite_numbers_as_javascript_does() {
        let mut text = NumberText::new();
        assert_eq!(text.string(f64::NAN), "NaN");
        assert_eq!(text.string(f64::INFINITY), "Infinity");
        assert_eq!(text.string(f64::NEG_INFINITY), "-Infinity");
        assert_eq!(text.json(f64::NAN), "null");
        assert_eq!(text.string(-0.0), "0");
        assert_eq!(text.string(1e21), "1e+21");
        assert_eq!(text.string(1e-7), "1e-7");
        assert_eq!(text.string(0.1 + 0.2), "0.30000000000000004");
    }
}
