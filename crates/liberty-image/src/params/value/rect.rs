//! Pixel rectangles and the `rect=left,top,width,height` parameter.

use crate::params::ParamError;

/// An axis-aligned pixel rectangle with a non-zero size.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Rect {
    /// Offset from the left edge.
    pub left: u32,
    /// Offset from the top edge.
    pub top: u32,
    /// Width in pixels (≥ 1).
    pub width: u32,
    /// Height in pixels (≥ 1).
    pub height: u32,
}

impl Rect {
    /// The rectangle covering a whole `width`×`height` image.
    pub const fn full(width: u32, height: u32) -> Self {
        Self {
            left: 0,
            top: 0,
            width,
            height,
        }
    }

    /// Parses a `rect` value: four comma-separated integers, width and height ≥ 1.
    pub fn parse(value: &str) -> Result<Self, ParamError> {
        const EXPECTED: &str = "`left,top,width,height` with width and height ≥ 1";
        let parts: Vec<&str> = value.split(',').collect();
        let [left, top, width, height] = parts.as_slice() else {
            return Err(ParamError::invalid("rect", value, EXPECTED));
        };
        let field = |raw: &str, min: u32| {
            Some(raw)
                .filter(|raw| !raw.is_empty() && raw.bytes().all(|b| b.is_ascii_digit()))
                .and_then(|raw| raw.parse::<u32>().ok())
                .filter(|&n| n >= min)
                .ok_or_else(|| ParamError::invalid("rect", value, EXPECTED))
        };
        Ok(Self {
            left: field(left, 0)?,
            top: field(top, 0)?,
            width: field(width, 1)?,
            height: field(height, 1)?,
        })
    }

    /// The part of `self` inside a `width`×`height` image, if any.
    pub fn intersect(self, width: u32, height: u32) -> Option<Self> {
        let right = u64::from(self.left) + u64::from(self.width);
        let bottom = u64::from(self.top) + u64::from(self.height);
        let right = u32::try_from(right.min(u64::from(width))).ok()?;
        let bottom = u32::try_from(bottom.min(u64::from(height))).ok()?;
        (self.left < right && self.top < bottom).then(|| Self {
            left: self.left,
            top: self.top,
            width: right - self.left,
            height: bottom - self.top,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_four_integers() {
        assert_eq!(
            Rect::parse("10,20,300,400"),
            Ok(Rect {
                left: 10,
                top: 20,
                width: 300,
                height: 400
            })
        );
    }

    #[test]
    fn rejects_malformed() {
        for bad in [
            "",
            "1,2,3",
            "1,2,3,4,5",
            "0,0,0,10",
            "0,0,10,0",
            "-1,0,1,1",
            "a,b,c,d",
            "1, 2,3,4",
        ] {
            assert!(Rect::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn intersect_clips_to_image() {
        let rect = Rect::parse("50,50,100,100").unwrap();
        assert_eq!(
            rect.intersect(120, 200),
            Some(Rect::parse("50,50,70,100").unwrap())
        );
        assert_eq!(rect.intersect(50, 200), None);
        assert_eq!(
            Rect::full(10, 10).intersect(10, 10),
            Some(Rect::full(10, 10))
        );
    }

    #[test]
    fn intersect_survives_overflowing_extent() {
        let rect = Rect {
            left: u32::MAX - 1,
            top: 0,
            width: u32::MAX,
            height: 1,
        };
        assert_eq!(rect.intersect(10, 10), None);
    }
}
