//! `round(num, prec)` with JavaScript `toFixed` semantics.

use crate::Invariant;
use crate::value::Value;

/// `round(num, prec)` (groq-js `global.ts:150-177`): half away from zero at
/// precision 0, JavaScript `Number(num.toFixed(prec))` otherwise. A
/// precision that is not a non-negative integer is null.
pub(super) fn round(num: &Value, precision: Option<&Value>) -> Result<Value, Invariant> {
    let Value::Number(num) = *num else {
        return Ok(Value::Null);
    };
    let precision = match precision {
        None => 0.0,
        Some(Value::Number(p)) if *p >= 0.0 && p.fract() == 0.0 => *p,
        Some(_) => return Ok(Value::Null),
    };
    if precision == 0.0 {
        // `-Math.round(-num)` for negatives: half away from zero both ways.
        return Ok(Value::number(num.round()));
    }
    to_fixed(num, precision).map(Value::number)
}

/// `Number(num.toFixed(digits))` for `digits > 0` (ECMAScript
/// `Number.prototype.toFixed`): the decimal with `digits` fraction digits
/// nearest to the exact binary value of `num`, the larger magnitude on an
/// exact tie, read back as a double. `|num| ≥ 1e21` is returned unchanged,
/// as `toFixed` then formats with `String(num)`.
///
/// unverified: groq-js throws a `RangeError` for `digits > 100`; this
/// continues the same rule instead (a double has at most 1074 fraction
/// digits, so beyond those rounding is the identity).
///
/// `O(d)` for the `d ≤ 1074` exact fraction digits of `num`.
fn to_fixed(num: f64, digits: f64) -> Result<f64, Invariant> {
    let exact_digits = fraction_digits(num);
    #[expect(clippy::cast_precision_loss, reason = "at most 1074")]
    let exact = exact_digits as f64;
    if num.abs() >= 1e21 || digits >= exact {
        return Ok(num);
    }
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a non-negative integer below `exact_digits`"
    )]
    let digits = digits as usize;
    // Exact: `exact_digits` fraction digits print `num` without rounding.
    let mut text = format!("{:.exact_digits$}", num.abs()).into_bytes();
    // `exact_digits ≥ 1` fraction digits follow the point.
    let point = text.len() - exact_digits - 1;
    let cut = point + 1 + digits;
    // The first dropped digit decides; an exact tie (`5` then zeros) rounds
    // up, which is away from zero.
    let round_up = text.get(cut).is_some_and(|&d| d >= b'5');
    text.truncate(cut);
    if round_up {
        increment(&mut text);
    }
    // ASCII digits and a point: each byte is its own char.
    let text: String = text.into_iter().map(char::from).collect();
    let magnitude: f64 = text.parse().map_err(Invariant::NumberFormat)?;
    Ok(if num < 0.0 { -magnitude } else { magnitude })
}

/// Adds one unit in the last place to a decimal digit string.
fn increment(digits: &mut Vec<u8>) {
    for digit in digits.iter_mut().rev() {
        match *digit {
            b'9' => *digit = b'0',
            b'.' => {}
            _ => {
                *digit += 1;
                return;
            }
        }
    }
    digits.insert(0, b'1');
}

/// The number of decimal fraction digits of the exact value of `num`: `k`
/// where `num = m · 2^-k` with `m` an odd integer (zero for integers).
fn fraction_digits(num: f64) -> usize {
    let bits = num.to_bits();
    let biased = (bits >> 52) & 0x7ff;
    let mut mantissa = bits & ((1 << 52) - 1);
    if mantissa == 0 && biased == 0 {
        return 0;
    }
    let mut power: i64 = if biased == 0 {
        -1074
    } else {
        mantissa |= 1 << 52;
        #[expect(clippy::cast_possible_wrap, reason = "11 bits")]
        let biased = biased as i64;
        biased - 1075
    };
    power += i64::from(mantissa.trailing_zeros());
    #[expect(clippy::cast_sign_loss, reason = "clamped to 0..=1074")]
    let digits = (-power).clamp(0, 1074) as usize;
    digits
}

#[cfg(test)]
mod tests {
    use super::{fraction_digits, to_fixed};

    #[test]
    fn to_fixed_matches_javascript() {
        // `Number(x.toFixed(p))` in Node.js.
        let cases: &[(f64, f64, f64)] = &[
            (1.25, 1.0, 1.3),
            (-1.25, 1.0, -1.3),
            (1.005, 2.0, 1.0),
            (1.2345, 3.0, 1.234),
            (1.45, 1.0, 1.4),
            (8.345, 2.0, 8.35),
            (9.995, 2.0, 9.99),
            (99.95, 1.0, 100.0),
            (-0.05, 1.0, -0.1),
            (1e-7, 7.0, 1e-7),
            (0.000_001_234, 8.0, 0.000_001_23),
            (123_456.789, 1.0, 123_456.8),
        ];
        for &(num, digits, expected) in cases {
            let rounded = to_fixed(num, digits).unwrap_or_else(|e| panic!("{num}: {e}"));
            assert_eq!(rounded.to_bits(), expected.to_bits(), "{num} to {digits}");
        }
    }

    #[test]
    fn fraction_digits_are_exact() {
        assert_eq!(fraction_digits(0.0), 0);
        assert_eq!(fraction_digits(3.0), 0);
        assert_eq!(fraction_digits(0.5), 1);
        assert_eq!(fraction_digits(0.25), 2);
        assert_eq!(fraction_digits(1.1), 51);
        assert_eq!(fraction_digits(5e-324), 1074);
        assert_eq!(fraction_digits(1e300), 0);
    }
}
