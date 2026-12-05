//! Numeric parameter values: exact decimal parsing to millionths, then
//! rounding and range handling as the [`CompatPolicy`] says.

use std::num::IntErrorKind;

use crate::compat::{CompatPolicy, Fractional, OutOfRange};
use crate::params::ParamError;

/// Millionths per unit.
const MICRO: i64 = 1_000_000;

/// The accepted range of one numeric parameter.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Spec {
    pub(crate) param: &'static str,
    /// Inclusive minimum, in whole units for [`integer`] and millionths for [`decimal`].
    pub(crate) min: i64,
    /// Inclusive maximum, same unit as `min`.
    pub(crate) max: i64,
    pub(crate) expected: &'static str,
    /// With [`OutOfRange::Clamp`], a value below `min` means "not given"
    /// (`w=0`, `blur=0`, `dpr=0`) instead of clamping up.
    pub(crate) below_min_is_absent: bool,
    /// Which of the policy's out-of-range choices governs this parameter.
    pub(crate) governed_by: fn(&CompatPolicy) -> OutOfRange,
}

/// Most numeric parameters follow [`CompatPolicy::out_of_range`].
pub(crate) fn general(policy: &CompatPolicy) -> OutOfRange {
    policy.out_of_range
}

/// `fp-x` and `fp-y` follow [`CompatPolicy::focal_out_of_range`].
pub(crate) fn focal(policy: &CompatPolicy) -> OutOfRange {
    policy.focal_out_of_range
}

/// Parses an integer parameter; `Ok(None)` means "treat as absent".
pub(crate) fn integer(
    spec: Spec,
    value: &str,
    policy: &CompatPolicy,
) -> Result<Option<i64>, ParamError> {
    let micros = micros(value, policy.exponent_numbers)
        .ok_or_else(|| ParamError::invalid(spec.param, value, spec.expected))?;
    if micros % MICRO != 0 && policy.fractional == Fractional::Reject {
        return Err(ParamError::invalid(spec.param, value, spec.expected));
    }
    let rounded = (micros.saturating_add(MICRO / 2)).div_euclid(MICRO);
    in_range(spec, rounded, value, policy, 1)
}

/// Parses a fractional parameter as millionths; `Ok(None)` means "treat as absent".
pub(crate) fn decimal(
    spec: Spec,
    value: &str,
    policy: &CompatPolicy,
) -> Result<Option<Decimal>, ParamError> {
    let micros = micros(value, policy.exponent_numbers)
        .ok_or_else(|| ParamError::invalid(spec.param, value, spec.expected))?;
    in_range(spec, micros, value, policy, MICRO)?
        .map(|m| {
            u32::try_from(m)
                .map(Decimal::from_micros)
                .map_err(|source| ParamError::Narrowing {
                    param: spec.param,
                    value: value.to_owned(),
                    source,
                })
        })
        .transpose()
}

fn in_range(
    spec: Spec,
    number: i64,
    value: &str,
    policy: &CompatPolicy,
    unit: i64,
) -> Result<Option<i64>, ParamError> {
    if (spec.min..=spec.max).contains(&number) {
        return Ok(Some(number));
    }
    match (spec.governed_by)(policy) {
        OutOfRange::Reject => Err(ParamError::OutOfRange {
            param: spec.param,
            value: value.to_owned(),
            expected: spec.expected,
            min: bound_text(spec.min, unit),
            max: bound_text(spec.max, unit),
        }),
        OutOfRange::Clamp if number < spec.min && spec.below_min_is_absent => Ok(None),
        OutOfRange::Clamp => Ok(Some(number.clamp(spec.min, spec.max))),
    }
}

/// A range bound of `unit`s per whole number as text: `0`, `1`, `0.5`.
fn bound_text(bound: i64, unit: i64) -> String {
    let (whole, fraction) = (bound / unit, (bound % unit).abs());
    if fraction == 0 {
        return whole.to_string();
    }
    let digits = unit.ilog10() as usize;
    let text = format!("{fraction:0digits$}");
    format!("{whole}.{}", text.trim_end_matches('0'))
}

/// Parses `[-]digits[.digits][e[-]digits]` exactly into millionths (rounded
/// half up at the sixth decimal, saturating far outside any parameter range).
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    reason = "each cast is clamped to its target range first, or is a slice length"
)]
pub(crate) fn micros(text: &str, exponent: bool) -> Option<i64> {
    let (negative, unsigned) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text),
    };
    let (mantissa, exp) = match unsigned.find(['e', 'E']) {
        Some(at) if exponent => {
            let exp_text = unsigned.get(at + 1..)?;
            let digits = exp_text.strip_prefix('-').unwrap_or(exp_text);
            if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            (
                unsigned.get(..at)?,
                exponent_value(exp_text)?.clamp(-400, 400),
            )
        }
        _ => (unsigned, 0),
    };
    let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let all_digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    if whole.len() + fraction.len() == 0 || !all_digits(whole) || !all_digits(fraction) {
        return None;
    }
    let mut digits: u128 = 0;
    let mut saturated = false;
    for byte in whole.bytes().chain(fraction.bytes()) {
        let next = digits
            .checked_mul(10)
            .and_then(|d| d.checked_add(u128::from(byte - b'0')));
        match next {
            Some(d) if d < 10_u128.pow(36) => digits = d,
            _ => saturated = true,
        }
    }
    // A slice is at most `isize::MAX` long, so its length fits an i64.
    let fraction_len = fraction.len() as i64;
    // value = digits × 10^(exp − fraction_len); in millionths: × 10^(6 + exp − fraction_len).
    let power = 6 + exp - fraction_len;
    // 10^39 overflows u128, so any larger power behaves the same as 39.
    let ten_pow = 10_u128.checked_pow(power.unsigned_abs().min(39) as u32);
    let scaled = if saturated {
        u128::MAX
    } else if power >= 0 {
        ten_pow
            .and_then(|f| digits.checked_mul(f))
            .unwrap_or(u128::MAX)
    } else {
        match ten_pow {
            Some(divisor) => (digits + divisor / 2) / divisor,
            None => 0,
        }
    };
    // Saturate far outside any parameter range: at `i64::MAX / 2`.
    let magnitude = scaled.min((i64::MAX / 2).unsigned_abs().into()) as i64;
    Some(if negative { -magnitude } else { magnitude })
}

/// The value of an exponent `[-]digits`; one past `i64` saturates toward
/// its own sign (any exponent beyond ±400 means the same).
fn exponent_value(text: &str) -> Option<i64> {
    match text.parse::<i64>() {
        Ok(exponent) => Some(exponent),
        Err(error) => match error.kind() {
            IntErrorKind::PosOverflow => Some(i64::MAX),
            IntErrorKind::NegOverflow => Some(i64::MIN),
            _ => None,
        },
    }
}

/// A non-negative fixed-point decimal with six fractional digits (`fp-x`, `dpr`).
///
/// Fixed point keeps planning in exact integer arithmetic.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Decimal(u32);

impl Decimal {
    /// Micro-units per whole unit.
    pub const SCALE: u32 = 1_000_000;
    /// Zero.
    pub const ZERO: Self = Self(0);
    /// One half.
    pub const HALF: Self = Self(Self::SCALE / 2);
    /// One.
    pub const ONE: Self = Self(Self::SCALE);

    /// A decimal from millionths.
    pub const fn from_micros(micros: u32) -> Self {
        Self(micros)
    }

    /// The value in millionths.
    pub const fn micros(self) -> u32 {
        self.0
    }

    /// The value as a float (for display and effects only).
    pub fn to_f64(self) -> f64 {
        f64::from(self.0) / f64::from(Self::SCALE)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn micros_is_exact() {
        let m = |s| micros(s, true);
        assert_eq!(m("1.5"), Some(1_500_000));
        assert_eq!(m(".25"), Some(250_000));
        assert_eq!(m("2."), Some(2_000_000));
        assert_eq!(m("-3"), Some(-3_000_000));
        assert_eq!(m("0.1234565"), Some(123_457));
        assert_eq!(m("1e-7"), Some(0));
        assert_eq!(m("5e-7"), Some(1));
        assert_eq!(m("2.5E2"), Some(250_000_000));
        assert_eq!(m("1e400"), Some(i64::MAX / 2));
        // An exponent past `i64` saturates toward its own sign.
        assert_eq!(m("1e-99999999999999999999"), Some(0));
        assert_eq!(m("1e99999999999999999999"), Some(i64::MAX / 2));
        assert_eq!(
            m("99999999999999999999999999999999999999999"),
            Some(i64::MAX / 2)
        );
        for bad in [
            "", ".", "-", "1.2.3", "inf", "NaN", "e5", "1e", "1e+", "+1", " 1", "0x10",
        ] {
            assert_eq!(m(bad), None, "{bad}");
        }
        assert_eq!(micros("1e1", false), None);
    }

    const W: Spec = Spec {
        param: "w",
        min: 1,
        max: 100,
        expected: "1 to 100",
        below_min_is_absent: true,
        governed_by: general,
    };

    #[test]
    fn integer_rounds_and_clamps_by_default() {
        let lenient = CompatPolicy::default();
        assert_eq!(integer(W, "50.5", &lenient), Ok(Some(51)));
        assert_eq!(integer(W, "50.49", &lenient), Ok(Some(50)));
        assert_eq!(integer(W, "1e1", &lenient), Ok(Some(10)));
        assert_eq!(integer(W, "101", &lenient), Ok(Some(100)));
        assert_eq!(integer(W, "0", &lenient), Ok(None));
        assert_eq!(integer(W, "-4", &lenient), Ok(None));
        let clamp_up = Spec {
            below_min_is_absent: false,
            ..W
        };
        assert_eq!(integer(clamp_up, "0", &lenient), Ok(Some(1)));
        assert!(integer(W, "abc", &lenient).is_err());
    }

    #[test]
    fn integer_strict_rejects() {
        let strict = CompatPolicy::strict();
        assert!(matches!(
            integer(W, "50.5", &strict),
            Err(ParamError::InvalidValue { .. })
        ));
        assert!(matches!(
            integer(W, "1e1", &strict),
            Err(ParamError::InvalidValue { .. })
        ));
        assert!(matches!(
            integer(W, "101", &strict),
            Err(ParamError::OutOfRange { .. })
        ));
        assert!(matches!(
            integer(W, "0", &strict),
            Err(ParamError::OutOfRange { .. })
        ));
        assert_eq!(integer(W, "100", &strict), Ok(Some(100)));
    }

    #[test]
    fn bounds_are_worded_as_numbers() {
        assert_eq!(bound_text(0, MICRO), "0");
        assert_eq!(bound_text(MICRO, MICRO), "1");
        assert_eq!(bound_text(500_000, MICRO), "0.5");
        assert_eq!(bound_text(5_000_000, MICRO), "5");
        assert_eq!(bound_text(-1_250_000, MICRO), "-1.25");
        assert_eq!(bound_text(100_000, 1), "100000");
    }

    #[test]
    fn decimal_clamps_into_unit_range() {
        let unit = Spec {
            param: "fp-x",
            min: 0,
            max: 1_000_000,
            expected: "0 to 1",
            below_min_is_absent: false,
            governed_by: general,
        };
        let lenient = CompatPolicy::default();
        assert_eq!(decimal(unit, "1.5", &lenient), Ok(Some(Decimal::ONE)));
        assert_eq!(decimal(unit, "-0.5", &lenient), Ok(Some(Decimal::ZERO)));
        assert_eq!(decimal(unit, "1e-7", &lenient), Ok(Some(Decimal::ZERO)));
    }
}
