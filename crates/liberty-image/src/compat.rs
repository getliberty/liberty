//! [`CompatPolicy`]: every behaviour where Sanity's CDN has not been observed yet.
//!
//! Until recorded CDN fixtures exist, each field defaults to the least
//! surprising behaviour for URLs that real clients produce. Every field names
//! the fixture that settles it. Guesses that are not configurable are listed
//! at the end of this comment so they are found in one place:
//!
//! - `fm=json` uses imgix-style keys (unverified: settle with fixture `fm-json-keys`).
//! - `blur` maps to Gaussian σ = blur / 20, `sharp` to unsharp σ = 0.5 + sharp / 50
//!   (unverified: settle with fixtures `blur-50`, `sharp-50`).
//! - Palette populations are counted on a ≤ 100 px sample
//!   (unverified: settle with fixture `palette-population-scale`).
//! - SVG is never rasterised: every request gets the stored file
//!   (unverified: settle with fixtures `svg-w100`, `svg-fm-png`, `svg-auto-format`).
//! - Output is converted to sRGB unless `cs=origin`
//!   (unverified: settle with fixtures `p3-jpeg-w100`, `p3-jpeg-cs-origin`).

use crate::params::{Fit, Rgba};

/// What to do with a number that has a fraction where an integer is expected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Fractional {
    /// Round half up (`w=300.5` → 301).
    Round,
    /// Reject the value.
    Reject,
}

/// What to do with a known parameter given more than once.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Repeated {
    /// The last occurrence wins (`w=100&w=200` → 200).
    LastWins,
    /// Reject the query.
    Reject,
}

/// What to do with a number outside its documented range, or with `min-*` > `max-*`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OutOfRange {
    /// Clamp into range (`q=101` → 100); zero or below for an optional
    /// effect or size (`blur=0`, `w=0`, `dpr=0`) means "not given".
    Clamp,
    /// Reject the value.
    Reject,
}

/// What to do with an unknown keyword or unparsable value (`fit=bogus`, `w=abc`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum InvalidValue {
    /// Ignore the parameter, as if it were absent.
    Ignore,
    /// Reject the query.
    Reject,
}

/// Behaviour choices that recorded CDN fixtures will settle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CompatPolicy {
    /// unverified: settle with fixture `w-fractional` (`w=300.5`).
    pub fractional: Fractional,
    /// unverified: settle with fixture `w-repeated` (`w=100&w=200`).
    pub repeated: Repeated,
    /// Accept exponent notation (`fp-x=1e-7`).
    /// unverified: settle with fixture `fp-x-exponent`.
    pub exponent_numbers: bool,
    /// unverified: settle with fixtures `q-101`, `blur-0`, `min-w-gt-max-w`.
    pub out_of_range: OutOfRange,
    /// `fp-x`/`fp-y` outside 0..1. Settled by the hosted CDN (oracle fixture
    /// `cdn-focal-point`, image CDN fixture `fp-out-of-range`): refused.
    pub focal_out_of_range: OutOfRange,
    /// unverified: settle with fixtures `fit-bogus`, `auto-compress`, `w-abc`.
    pub invalid: InvalidValue,
    /// `fit` when `w`/`h` are given without one (imgix's default is `clip`).
    /// unverified: settle with fixture `wh-no-fit`.
    pub default_fit: Fit,
    /// Canvas colour for `fill`/`fillmax`/`pad` without `bg`; `None` is transparent
    /// (flattened to white for JPEG). unverified: settle with fixture `fill-default-bg`.
    pub fill_background: Option<Rgba>,
    /// Order of `or` and `flip` (imgix applies `or` first).
    /// unverified: settle with fixture `flip-h-or-90`.
    pub orientation_order: OrientationOrder,
    /// Offer AVIF to `auto=format` clients that accept it (encoding is slow).
    /// unverified: settle with fixture `chrome-accept-auto-format`.
    pub auto_format_avif: bool,
    /// Animated GIF/WebP/APNG without `frame`. unverified: settle with fixtures
    /// `gif-animated-w100`, `gif-animated-auto-format`, `gif-animated-frame-1`.
    pub animation: Animation,
}

/// The order in which `or` and `flip` apply.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OrientationOrder {
    /// Rotate, then mirror.
    RotateThenFlip,
    /// Mirror, then rotate.
    FlipThenRotate,
}

/// What to do with an animated source when no `frame` is given.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Animation {
    /// Serve the stored animation unchanged (interim: only first frames can be rendered).
    ServeOriginal,
    /// Render the first frame.
    FirstFrame,
}

impl Default for CompatPolicy {
    fn default() -> Self {
        Self {
            fractional: Fractional::Round,
            repeated: Repeated::LastWins,
            exponent_numbers: true,
            out_of_range: OutOfRange::Clamp,
            focal_out_of_range: OutOfRange::Reject,
            invalid: InvalidValue::Ignore,
            default_fit: Fit::Clip,
            fill_background: None,
            orientation_order: OrientationOrder::RotateThenFlip,
            auto_format_avif: false,
            animation: Animation::ServeOriginal,
        }
    }
}

impl CompatPolicy {
    /// Rejects anything outside the documented parameter grammar.
    pub fn strict() -> Self {
        Self {
            fractional: Fractional::Reject,
            repeated: Repeated::Reject,
            exponent_numbers: false,
            out_of_range: OutOfRange::Reject,
            focal_out_of_range: OutOfRange::Reject,
            invalid: InvalidValue::Reject,
            ..Self::default()
        }
    }
}
