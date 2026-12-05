//! Query string → [`TransformParams`], under a [`CompatPolicy`].
//!
//! Unknown keys are always ignored (clients add cache busters such as `v=`).
//! Malformed values, ranges, repeats and fractions follow the policy.

use std::collections::HashSet;
use std::num::TryFromIntError;

use super::number::{Spec, decimal, focal, general, integer};
use crate::compat::{CompatPolicy, InvalidValue, OutOfRange, Repeated};
use crate::encode::{OutputFormat, PARAM_EXPECTED};
use crate::params::{
    ColorSpace, Crop, Download, Fit, Flip, ParamError, Rect, Rgba, Rotation, TransformParams,
};

/// Whether a value below a range's minimum means "not given" (`w=0`) or is
/// clamped up to it (`q=-5`). Only consulted under [`OutOfRange::Clamp`].
macro_rules! below_min {
    (absent) => {
        true
    };
    (clamp) => {
        false
    };
}

/// The numeric parameters: key, field, range and what lies below it.
///
/// Integer rows give the error text from their range and check at compile
/// time that the field type holds the whole range, so a narrowing can never
/// turn a valid value into "absent". Decimal rows count millionths and
/// carry their own text.
macro_rules! image_params {
    (
        integers { $( $key:literal => $field:ident: $ty:ty = $min:literal..=$max:literal, $below:ident; )* }
        decimals { $( $dkey:literal => $dfield:ident = $dmin:literal..=$dmax:literal, $dexpected:literal, $dbelow:ident, $dgoverned:ident; )* }
    ) => {
        // The ranges are written without separators: they are rendered into error text.
        #[expect(clippy::unreadable_literal, reason = "range bounds appear verbatim in error text")]
        const _: () = {
            $( assert!(
                <$ty>::MIN as i128 <= $min as i128 && $max as i128 <= <$ty>::MAX as i128,
                "the field type must hold the parameter's whole range"
            ); )*
        };

        impl TransformParams {
            /// Applies `key` if it is a numeric parameter; `false` when it is not one.
            #[expect(clippy::unreadable_literal, reason = "range bounds appear verbatim in error text")]
            fn apply_numeric(
                &mut self,
                key: &str,
                value: &str,
                policy: &CompatPolicy,
            ) -> Result<bool, ParamError> {
                match key {
                    $( $key => {
                        let spec = Spec {
                            param: $key,
                            min: $min,
                            max: $max,
                            expected: concat!("an integer from ", $min, " to ", $max),
                            below_min_is_absent: below_min!($below),
                            governed_by: general,
                        };
                        self.$field = narrow(spec, integer(spec, value, policy)?, value)?;
                    } )*
                    $( $dkey => {
                        let spec = Spec {
                            param: $dkey,
                            min: $dmin,
                            max: $dmax,
                            expected: $dexpected,
                            below_min_is_absent: below_min!($dbelow),
                            governed_by: $dgoverned,
                        };
                        self.$dfield = decimal(spec, value, policy)?;
                    } )*
                    _ => return Ok(false),
                }
                Ok(true)
            }
        }
    };
}

image_params! {
    integers {
        "w" => width: u32 = 1..=100000, absent;
        "h" => height: u32 = 1..=100000, absent;
        "min-w" => min_width: u32 = 1..=100000, absent;
        "max-w" => max_width: u32 = 1..=100000, absent;
        "min-h" => min_height: u32 = 1..=100000, absent;
        "max-h" => max_height: u32 = 1..=100000, absent;
        "q" => quality: u8 = 0..=100, clamp;
        "blur" => blur: u16 = 1..=2000, absent;
        "sharp" => sharpen: u8 = 1..=100, absent;
        "sat" => saturation: i8 = -100..=100, clamp;
        "pad" => pad: u16 = 0..=10000, clamp;
        "frame" => frame: u32 = 1..=1, clamp;
    }
    decimals {
        "dpr" => dpr = 1..=5_000_000, "a number greater than 0 and at most 5", absent, general;
        "fp-x" => focal_x = 0..=1_000_000, "0.0 to 1.0", clamp, focal;
        "fp-y" => focal_y = 0..=1_000_000, "0.0 to 1.0", clamp, focal;
    }
}

/// Narrows a validated integer to its field type. The compile-time check in
/// [`image_params!`] makes failure impossible; if it ever happened it is an
/// error, never "absent".
fn narrow<T: TryFrom<i64, Error = TryFromIntError>>(
    spec: Spec,
    number: Option<i64>,
    value: &str,
) -> Result<Option<T>, ParamError> {
    number
        .map(|n| {
            T::try_from(n).map_err(|source| ParamError::Narrowing {
                param: spec.param,
                value: value.to_owned(),
                source,
            })
        })
        .transpose()
}

impl TransformParams {
    /// Parses a query string (with or without the leading `?`) under the default policy.
    pub fn parse(query: &str) -> Result<Self, ParamError> {
        Self::parse_with(query, &CompatPolicy::default())
    }

    /// Parses a query string under `policy`.
    pub fn parse_with(query: &str, policy: &CompatPolicy) -> Result<Self, ParamError> {
        let query = query.strip_prefix('?').unwrap_or(query);
        Self::from_pairs_with(form_urlencoded::parse(query.as_bytes()), policy)
    }

    /// Builds parameters from already-decoded pairs under the default policy.
    pub fn from_pairs<K, V>(pairs: impl IntoIterator<Item = (K, V)>) -> Result<Self, ParamError>
    where
        K: AsRef<str>,
        V: AsRef<str>,
    {
        Self::from_pairs_with(pairs, &CompatPolicy::default())
    }

    /// Builds parameters from already-decoded pairs under `policy`.
    pub fn from_pairs_with<K, V>(
        pairs: impl IntoIterator<Item = (K, V)>,
        policy: &CompatPolicy,
    ) -> Result<Self, ParamError>
    where
        K: AsRef<str>,
        V: AsRef<str>,
    {
        let mut params = Self::default();
        let mut seen = HashSet::new();
        for (key, value) in pairs {
            let (key, value) = (key.as_ref(), value.as_ref());
            let known = match params.apply(key, value, policy) {
                Ok(known) => known,
                Err(ParamError::InvalidValue { .. } | ParamError::Unsupported { .. })
                    if policy.invalid == InvalidValue::Ignore =>
                {
                    true
                }
                Err(error) => return Err(error),
            };
            if known && !seen.insert(key.to_owned()) && policy.repeated == Repeated::Reject {
                return Err(ParamError::Duplicate(key.to_owned()));
            }
        }
        // `pad=0` is the same as no padding.
        params.pad = params.pad.filter(|&pad| pad > 0);
        params.resolve_bounds(policy)?;
        Ok(params)
    }

    /// Applies one pair (a later pair overwrites an earlier one); returns
    /// `false` when the key is unknown.
    fn apply(&mut self, key: &str, value: &str, policy: &CompatPolicy) -> Result<bool, ParamError> {
        if self.apply_numeric(key, value, policy)? {
            return Ok(true);
        }
        match key {
            "rect" => self.rect = Some(Rect::parse(value)?),
            "fit" => self.fit = Some(Fit::parse(value)?),
            "crop" => self.crop = Some(Crop::parse(value)?),
            "auto" => self.auto_format = parse_auto(value, policy)?,
            "fm" => {
                self.format = Some(
                    OutputFormat::from_param(value)
                        .ok_or_else(|| ParamError::invalid("fm", value, PARAM_EXPECTED))?,
                );
            }
            "bg" => self.background = Some(Rgba::parse_hex(value)?),
            "flip" => self.flip = Flip::parse(value)?,
            "or" => self.rotation = Rotation::parse(value)?,
            "invert" => self.invert = parse_bool("invert", value)?,
            "dl" => self.download = Some(Download::from_value(value)),
            "cs" => self.color_space = Some(ColorSpace::parse(value)?),
            _ => return Ok(false),
        }
        Ok(true)
    }

    /// `min-*` > `max-*`: clamp (the maximum wins) or reject.
    fn resolve_bounds(&mut self, policy: &CompatPolicy) -> Result<(), ParamError> {
        let pairs = [
            (
                &mut self.min_width,
                self.max_width,
                "`min-w` is greater than `max-w`",
            ),
            (
                &mut self.min_height,
                self.max_height,
                "`min-h` is greater than `max-h`",
            ),
        ];
        for (min, max, message) in pairs {
            if let (Some(low), Some(high)) = (*min, max)
                && low > high
            {
                match policy.out_of_range {
                    OutOfRange::Clamp => *min = Some(high),
                    OutOfRange::Reject => return Err(ParamError::Conflict(message)),
                }
            }
        }
        Ok(())
    }
}

/// `auto` takes a comma list (imgix style); only `format` has an effect and
/// other items are ignored or rejected per policy.
fn parse_auto(value: &str, policy: &CompatPolicy) -> Result<bool, ParamError> {
    let mut format = false;
    for item in value.split(',') {
        match item {
            "format" => format = true,
            _ if policy.invalid == InvalidValue::Ignore => {}
            _ => return Err(ParamError::invalid("auto", value, "format")),
        }
    }
    Ok(format)
}

fn parse_bool(param: &'static str, value: &str) -> Result<bool, ParamError> {
    match value {
        "" | "true" | "1" => Ok(true),
        "false" | "0" => Ok(false),
        _ => Err(ParamError::invalid(param, value, "true, false, 1 or 0")),
    }
}
