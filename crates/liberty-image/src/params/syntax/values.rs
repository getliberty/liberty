//! Enumerated parameter values: `fit`, `crop`, `flip`, `or`, `fm`, `cs`.

use crate::params::ParamError;

/// How the image is fitted into the `w`×`h` box (`fit=`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Fit {
    /// Fit inside the box keeping the aspect ratio; may upscale. The default.
    #[default]
    Clip,
    /// Fill the box exactly, cropping the overflow (see [`Crop`]).
    Crop,
    /// Like `clip`, then pad to the box with `bg`.
    Fill,
    /// Like `max`, then pad to the box with `bg`.
    FillMax,
    /// Like `clip`, but never upscale.
    Max,
    /// Stretch to the box, ignoring the aspect ratio.
    Scale,
    /// Crop to the box's aspect ratio without exceeding the source size.
    Min,
}

impl Fit {
    pub(crate) fn parse(value: &str) -> Result<Self, ParamError> {
        Ok(match value {
            "clip" => Self::Clip,
            "crop" => Self::Crop,
            "fill" => Self::Fill,
            "fillmax" => Self::FillMax,
            "max" => Self::Max,
            "scale" => Self::Scale,
            "min" => Self::Min,
            _ => {
                return Err(ParamError::invalid(
                    "fit",
                    value,
                    "one of clip, crop, fill, fillmax, max, scale, min",
                ));
            }
        })
    }
}

/// A horizontal crop edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HorizontalEdge {
    /// Keep the left edge.
    Left,
    /// Keep the right edge.
    Right,
}

/// A vertical crop edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum VerticalEdge {
    /// Keep the top edge.
    Top,
    /// Keep the bottom edge.
    Bottom,
}

/// Which part of the image survives a crop (`crop=`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Crop {
    /// Keep the centre. The default.
    #[default]
    Center,
    /// Anchor to edges (`top`, `left`, `top,right`, …); a missing axis is centred.
    Edges {
        /// `left` or `right`, if given.
        horizontal: Option<HorizontalEdge>,
        /// `top` or `bottom`, if given.
        vertical: Option<VerticalEdge>,
    },
    /// Centre on `fp-x`/`fp-y`.
    FocalPoint,
    /// Keep the most detailed (highest entropy) window.
    Entropy,
}

impl Crop {
    pub(crate) fn parse(value: &str) -> Result<Self, ParamError> {
        const EXPECTED: &str =
            "center, focalpoint, entropy, or up to one of top/bottom plus one of left/right";
        let invalid = || ParamError::invalid("crop", value, EXPECTED);
        match value {
            "center" => return Ok(Self::Center),
            "focalpoint" => return Ok(Self::FocalPoint),
            "entropy" => return Ok(Self::Entropy),
            _ => {}
        }
        let mut horizontal = None;
        let mut vertical = None;
        for part in value.split(',') {
            match part {
                "left" | "right" if horizontal.is_none() => {
                    horizontal = Some(if part == "left" {
                        HorizontalEdge::Left
                    } else {
                        HorizontalEdge::Right
                    });
                }
                "top" | "bottom" if vertical.is_none() => {
                    vertical = Some(if part == "top" {
                        VerticalEdge::Top
                    } else {
                        VerticalEdge::Bottom
                    });
                }
                _ => return Err(invalid()),
            }
        }
        Ok(Self::Edges {
            horizontal,
            vertical,
        })
    }
}

/// Mirroring (`flip=h|v|hv`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Flip {
    /// Mirror left-right.
    pub horizontal: bool,
    /// Mirror top-bottom.
    pub vertical: bool,
}

impl Flip {
    pub(crate) fn parse(value: &str) -> Result<Self, ParamError> {
        match value {
            "h" => Ok(Self {
                horizontal: true,
                vertical: false,
            }),
            "v" => Ok(Self {
                horizontal: false,
                vertical: true,
            }),
            "hv" | "vh" => Ok(Self {
                horizontal: true,
                vertical: true,
            }),
            _ => Err(ParamError::invalid("flip", value, "h, v or hv")),
        }
    }
}

/// Clockwise rotation in quarter turns (`or=0|90|180|270`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Rotation {
    /// No rotation.
    #[default]
    None,
    /// 90° clockwise.
    Cw90,
    /// 180°.
    Cw180,
    /// 270° clockwise.
    Cw270,
}

impl Rotation {
    pub(crate) fn parse(value: &str) -> Result<Self, ParamError> {
        match value {
            "0" => Ok(Self::None),
            "90" => Ok(Self::Cw90),
            "180" => Ok(Self::Cw180),
            "270" => Ok(Self::Cw270),
            _ => Err(ParamError::invalid("or", value, "0, 90, 180 or 270")),
        }
    }

    /// Whether this rotation swaps width and height.
    pub fn swaps_axes(self) -> bool {
        matches!(self, Self::Cw90 | Self::Cw270)
    }
}

/// Output colour space (`cs=`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ColorSpace {
    /// Keep the source colour space.
    Origin,
    /// sRGB (what Liberty always produces).
    Srgb,
    /// Black and white (grayscale).
    BlackWhite,
}

impl ColorSpace {
    pub(crate) fn parse(value: &str) -> Result<Self, ParamError> {
        match value {
            "origin" => Ok(Self::Origin),
            "srgb" => Ok(Self::Srgb),
            "b-w" => Ok(Self::BlackWhite),
            "cmyk" => Err(ParamError::Unsupported {
                param: "cs",
                value: value.to_owned(),
            }),
            _ => Err(ParamError::invalid(
                "cs",
                value,
                "origin, srgb, cmyk or b-w",
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crop_edges_combine_one_per_axis() {
        assert_eq!(
            Crop::parse("top,left"),
            Ok(Crop::Edges {
                horizontal: Some(HorizontalEdge::Left),
                vertical: Some(VerticalEdge::Top)
            })
        );
        assert_eq!(
            Crop::parse("right"),
            Ok(Crop::Edges {
                horizontal: Some(HorizontalEdge::Right),
                vertical: None
            })
        );
        for bad in [
            "top,bottom",
            "left,right",
            "top,top",
            "center,top",
            "",
            "top,",
            "faces",
        ] {
            assert!(Crop::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn rotation_axes() {
        assert!(Rotation::Cw90.swaps_axes());
        assert!(!Rotation::Cw180.swaps_axes());
        assert!(Rotation::parse("45").is_err());
    }

    #[test]
    fn cmyk_is_recognised_but_unsupported() {
        assert!(matches!(
            ColorSpace::parse("cmyk"),
            Err(ParamError::Unsupported { .. })
        ));
        assert!(matches!(
            ColorSpace::parse("rgb"),
            Err(ParamError::InvalidValue { .. })
        ));
    }
}
