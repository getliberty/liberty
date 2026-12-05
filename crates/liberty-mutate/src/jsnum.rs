//! JavaScript number semantics.
//!
//! `@sanity/mutator` computes with IEEE doubles: path indices, ranges and
//! `inc` deltas are JS numbers. The conversions between those doubles and
//! Rust integers live here, in one place.

use liberty_value::Value;

use crate::error::{ApplyFault, Fault};

/// A length or position as a JS number.
#[expect(
    clippy::cast_precision_loss,
    reason = "JS numbers are doubles; lengths beyond 2^53 do not occur"
)]
pub(crate) fn from_usize(n: usize) -> f64 {
    n as f64
}

/// A signed integer as a JS number.
#[expect(
    clippy::cast_precision_loss,
    reason = "JS numbers are doubles; values beyond 2^53 do not occur"
)]
pub(crate) fn from_i64(n: i64) -> f64 {
    n as f64
}

/// The array slot `i` addresses in an array of `len` elements, if any.
/// Non-integral or out-of-range indices address nothing (in JS they read
/// `undefined`).
pub(crate) fn slot(i: f64, len: usize) -> Option<usize> {
    if i.fract() != 0.0 || i < 0.0 || i >= from_usize(len) {
        return None;
    }
    Some(truncate(i))
}

/// The position `Array.prototype.slice` resolves `pos` to in an array of
/// `len` elements; `None` is `undefined`, which resolves to `default`.
pub(crate) fn slice_position(pos: Option<f64>, len: usize, default: usize) -> usize {
    let Some(pos) = pos else {
        return default;
    };
    let relative = if pos.is_nan() { 0.0 } else { pos.trunc() };
    let len_f = from_usize(len);
    if relative < 0.0 {
        truncate((len_f + relative).max(0.0))
    } else {
        truncate(relative.min(len_f))
    }
}

/// Truncates a non-negative, in-range double to `usize`.
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "callers pass non-negative values bounded by a collection length"
)]
fn truncate(n: f64) -> usize {
    n as usize
}

/// A double as a document value the way `JSON.stringify` keeps it: a
/// non-finite number becomes `null`.
pub(crate) fn to_value(n: f64) -> Value {
    if n.is_finite() {
        Value::Number(n)
    } else {
        Value::Null
    }
}

/// JavaScript's `ToNumber` applied to a string (`StringToNumber`): text that
/// is not a `StringNumericLiteral` is `NaN`. The error is an internal
/// invariant violation (validated text that `f64` does not parse).
pub(crate) fn parse_string(s: &str) -> Result<f64, Fault> {
    let trimmed = s.trim_matches(is_js_whitespace);
    if trimmed.is_empty() {
        return Ok(0.0);
    }
    let (sign, unsigned) = match trimmed.as_bytes().first() {
        Some(b'-') => (-1.0, &trimmed[1..]),
        Some(b'+') => (1.0, &trimmed[1..]),
        _ => (1.0, trimmed),
    };
    if unsigned == "Infinity" {
        return Ok(sign * f64::INFINITY);
    }
    if let Some(radix_value) = parse_radix(trimmed) {
        return Ok(radix_value);
    }
    if !is_decimal_literal(unsigned) {
        return Ok(f64::NAN);
    }
    let value = unsigned.parse::<f64>().map_err(|source| {
        Fault::from(ApplyFault::Decimal {
            text: unsigned.to_owned(),
            source,
        })
    })?;
    Ok(sign * value)
}

/// Whether `s` is a `StrUnsignedDecimalLiteral` other than `Infinity`:
/// `digits [. digits?] [exponent]` or `. digits [exponent]`, where the exponent
/// is `e`/`E`, an optional sign and digits. `f64::from_str` accepts all of these.
fn is_decimal_literal(s: &str) -> bool {
    let bytes = s.as_bytes();
    let digits = |at: &mut usize| {
        let start = *at;
        while bytes.get(*at).is_some_and(u8::is_ascii_digit) {
            *at += 1;
        }
        *at - start
    };
    let mut at = 0;
    let mut mantissa = digits(&mut at);
    if bytes.get(at) == Some(&b'.') {
        at += 1;
        mantissa += digits(&mut at);
    }
    if mantissa == 0 {
        return false;
    }
    if matches!(bytes.get(at), Some(b'e' | b'E')) {
        at += 1;
        if matches!(bytes.get(at), Some(b'+' | b'-')) {
            at += 1;
        }
        if digits(&mut at) == 0 {
            return false;
        }
    }
    at == bytes.len()
}

/// `0x`, `0o` and `0b` literals (unsigned only, as in JS).
fn parse_radix(s: &str) -> Option<f64> {
    let radix = match s.get(..2) {
        Some("0x" | "0X") => 16,
        Some("0o" | "0O") => 8,
        Some("0b" | "0B") => 2,
        _ => return None,
    };
    let digits = &s[2..];
    if digits.is_empty() {
        return Some(f64::NAN);
    }
    let mut value = 0.0_f64;
    for c in digits.chars() {
        let Some(d) = c.to_digit(radix) else {
            return Some(f64::NAN);
        };
        value = value * f64::from(radix) + f64::from(d);
    }
    Some(value)
}

/// JavaScript's `WhiteSpace` and `LineTerminator` (the `\s` class).
pub(crate) fn is_js_whitespace(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{0B}' | '\u{0C}' | '\r' | ' ' | '\u{A0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200A}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202F}'
                | '\u{205F}'
                | '\u{3000}'
                | '\u{FEFF}'
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_strings_like_javascript() {
        let n = |s: &str| parse_string(s).unwrap();
        assert_eq!(n(" 12 "), 12.0);
        assert_eq!(n(""), 0.0);
        assert_eq!(n("0x10"), 16.0);
        assert_eq!(n("-Infinity"), f64::NEG_INFINITY);
        assert_eq!(n(".5"), 0.5);
        assert_eq!(n("5."), 5.0);
        assert_eq!(n("-1.5E+2"), -150.0);
        assert_eq!(n("+2e-1"), 0.2);
        // Not a StringNumericLiteral: NaN, as `Number(s)` gives.
        for text in [
            "inf", "1a", ".", "e5", "1e", "1e+", "1-2", "1.2.3", "--1", "-0x10", "1_0",
        ] {
            assert!(n(text).is_nan(), "{text}");
        }
    }

    #[test]
    fn resolves_slice_positions() {
        assert_eq!(slice_position(Some(-1.0), 3, 0), 2);
        assert_eq!(slice_position(Some(-9.0), 3, 0), 0);
        assert_eq!(slice_position(Some(1.5), 3, 0), 1);
        assert_eq!(slice_position(Some(9.0), 3, 0), 3);
        assert_eq!(slice_position(None, 3, 3), 3);
    }
}
