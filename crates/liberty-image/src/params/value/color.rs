//! The `bg` colour: hex `RGB`, `ARGB`, `RRGGBB` or `AARRGGBB` (alpha first).

use crate::params::ParamError;

/// An 8-bit straight-alpha colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Rgba {
    /// Red channel.
    pub r: u8,
    /// Green channel.
    pub g: u8,
    /// Blue channel.
    pub b: u8,
    /// Alpha channel, 255 = opaque.
    pub a: u8,
}

impl Rgba {
    /// Opaque white, the flattening colour for formats without alpha.
    pub const WHITE: Self = Self::opaque(255, 255, 255);
    /// Fully transparent black, the default canvas colour.
    pub const TRANSPARENT: Self = Self {
        r: 0,
        g: 0,
        b: 0,
        a: 0,
    };

    /// An opaque colour.
    pub const fn opaque(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }

    /// Parses a `bg` value. A leading `#` is tolerated.
    pub fn parse_hex(value: &str) -> Result<Self, ParamError> {
        const EXPECTED: &str = "hex RGB, ARGB, RRGGBB or AARRGGBB";
        let digits = value.strip_prefix('#').unwrap_or(value);
        let nibbles: Option<Vec<u8>> = digits
            .chars()
            .map(|c| c.to_digit(16).and_then(|d| u8::try_from(d).ok()))
            .collect();
        let Some(nibbles) = nibbles else {
            return Err(ParamError::invalid("bg", value, EXPECTED));
        };
        let short = |n: u8| n << 4 | n;
        let pair = |i: usize| nibbles[i] << 4 | nibbles[i + 1];
        match nibbles.len() {
            3 => Ok(Self::opaque(
                short(nibbles[0]),
                short(nibbles[1]),
                short(nibbles[2]),
            )),
            4 => Ok(Self {
                a: short(nibbles[0]),
                r: short(nibbles[1]),
                g: short(nibbles[2]),
                b: short(nibbles[3]),
            }),
            6 => Ok(Self::opaque(pair(0), pair(2), pair(4))),
            8 => Ok(Self {
                a: pair(0),
                r: pair(2),
                g: pair(4),
                b: pair(6),
            }),
            _ => Err(ParamError::invalid("bg", value, EXPECTED)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_all_four_lengths() {
        assert_eq!(Rgba::parse_hex("f00"), Ok(Rgba::opaque(255, 0, 0)));
        assert_eq!(
            Rgba::parse_hex("8f00"),
            Ok(Rgba {
                r: 255,
                g: 0,
                b: 0,
                a: 0x88
            })
        );
        assert_eq!(
            Rgba::parse_hex("336699"),
            Ok(Rgba::opaque(0x33, 0x66, 0x99))
        );
        assert_eq!(
            Rgba::parse_hex("80336699"),
            Ok(Rgba {
                r: 0x33,
                g: 0x66,
                b: 0x99,
                a: 0x80
            })
        );
    }

    #[test]
    fn tolerates_hash_prefix_and_case() {
        assert_eq!(Rgba::parse_hex("#FFF"), Ok(Rgba::WHITE));
    }

    #[test]
    fn rejects_bad_lengths_and_digits() {
        for bad in [
            "",
            "f",
            "ff",
            "fffff",
            "fffffff",
            "fffffffff",
            "ggg",
            "red",
            "#",
        ] {
            assert!(Rgba::parse_hex(bad).is_err(), "{bad}");
        }
    }
}
