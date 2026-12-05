//! The intrinsic size of an SVG upload: the root element's `width`,
//! `height` and `viewBox` only (`quick-xml`, no entities).
//!
//! A streaming reader looks at the first 64 KiB until the first element and
//! stops there; nothing after the root start tag is read. Entities are never
//! resolved: a `<!DOCTYPE>` is skipped as opaque text and attribute values are
//! parsed raw, so a billion-laughs document costs the same as a plain one.
//! Complexity: O(min(len, 64 KiB)), no allocation beyond the reader's buffer.
//!
//! Lengths in `px` (or unitless), `pt`, `pc`, `mm`, `cm` and `in` are converted
//! at 96 dpi and rounded to whole pixels. Percentages and font-relative units
//! (`em`, `ex`) have no intrinsic size: such a side falls back to the
//! `viewBox` (the missing side keeps the `viewBox` aspect ratio), and with no
//! `viewBox` the SVG has no size ([`SvgSizeError::NoIntrinsicSize`]). A
//! `width` without a `height` and without a `viewBox` is also refused:
//! browsers would default the missing side to 150 px, but no recorded
//! reference does (fixture `svg-upload-dimensions`).
//!
//! If the root tag does not end inside the window, the answer is
//! [`SvgSizeError::WindowExceeded`] even when the prefix is also malformed.
//! The sizes are attacker-chosen up to `u32::MAX`: whoever rasterises an SVG
//! must apply the pixel limit to them.

use quick_xml::Reader;
use quick_xml::events::{BytesStart, Event};

/// How much of the file is looked at, at most.
const WINDOW: usize = 64 * 1024;

/// The longest prefix [`svg_size`] reads (its window and one byte that
/// tells a longer file): a caller reading only the start of a stored SVG
/// reads this much, and any longer prefix gives the same answer.
pub const SVG_SIZE_PREFIX_BYTES: usize = WINDOW + 1;

/// Intrinsic size of an SVG, in whole pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SvgSize {
    /// Width in pixels, at least 1.
    pub width: u32,
    /// Height in pixels, at least 1.
    pub height: u32,
}

/// Why an SVG has no usable intrinsic size.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SvgSizeError {
    /// The first 64 KiB end before the root element does.
    #[error("the root element does not end within the first {WINDOW} bytes")]
    WindowExceeded,
    /// The file has no element at all.
    #[error("the file has no root element")]
    NoRootElement,
    /// The root element is not `<svg>`.
    #[error("the root element is not <svg>")]
    NotSvg,
    /// The XML before the root element ends is malformed.
    #[error("malformed XML before the end of the root element: {0}")]
    Malformed(String),
    /// `width` or `height` is not a number with an optional unit.
    #[error("the `{attribute}` attribute is not a length")]
    BadLength {
        /// `width` or `height`.
        attribute: &'static str,
    },
    /// `viewBox` is not four numbers with a positive width and height.
    #[error("the `viewBox` attribute is not four numbers with a positive size")]
    BadViewBox,
    /// No absolute `width`/`height` and no `viewBox` to take a size from.
    #[error("the SVG has no absolute width and height and no viewBox")]
    NoIntrinsicSize,
    /// The size is zero or larger than a `u32`.
    #[error("the SVG size is zero or too large")]
    OutOfRange,
}

/// The intrinsic size of the SVG in `bytes`.
pub fn svg_size(bytes: &[u8]) -> Result<SvgSize, SvgSizeError> {
    let truncated = bytes.len() > WINDOW;
    let mut reader = Reader::from_reader(&bytes[..bytes.len().min(WINDOW)]);
    loop {
        match reader.read_event() {
            Ok(Event::Start(root) | Event::Empty(root)) => return root_size(&root),
            Ok(Event::Eof) | Err(_) if truncated => return Err(SvgSizeError::WindowExceeded),
            Ok(Event::Eof) => return Err(SvgSizeError::NoRootElement),
            Ok(_) => {}
            Err(e) => return Err(SvgSizeError::Malformed(e.to_string())),
        }
    }
}

/// A side as written: absolute pixels, or absent / relative.
type Side = Option<f64>;

fn root_size(root: &BytesStart<'_>) -> Result<SvgSize, SvgSizeError> {
    if root.local_name().as_ref() != "svg" {
        return Err(SvgSizeError::NotSvg);
    }
    let (mut width, mut height, mut view_box): (Side, Side, Option<(f64, f64)>) =
        (None, None, None);
    for attribute in root.attributes().with_checks(false) {
        let attribute = attribute.map_err(|e| SvgSizeError::Malformed(e.to_string()))?;
        match attribute.key.as_ref() {
            "width" => width = length(&attribute.value, "width")?,
            "height" => height = length(&attribute.value, "height")?,
            "viewBox" => view_box = Some(parse_view_box(&attribute.value)?),
            _ => {}
        }
    }
    let (width, height) = match (width, height, view_box) {
        (Some(w), Some(h), _) => (w, h),
        (Some(w), None, Some((vw, vh))) => (w, w * vh / vw),
        (None, Some(h), Some((vw, vh))) => (h * vw / vh, h),
        (None, None, Some(view_box)) => view_box,
        _ => return Err(SvgSizeError::NoIntrinsicSize),
    };
    Ok(SvgSize {
        width: whole_pixels(width)?,
        height: whole_pixels(height)?,
    })
}

/// A CSS length in pixels: `None` for relative units, `Err` for junk.
fn length(raw: &str, attribute: &'static str) -> Result<Side, SvgSizeError> {
    let bad = || SvgSizeError::BadLength { attribute };
    let text = raw.trim();
    let (number, unit) = split_unit(text);
    let pixels_per_unit = match unit {
        "" | "px" => 1.0,
        "pt" => 96.0 / 72.0,
        "pc" => 16.0,
        "mm" => 96.0 / 25.4,
        "cm" => 96.0 / 2.54,
        "in" => 96.0,
        "%" | "em" | "ex" => f64::NAN,
        _ => return Err(bad()),
    };
    let Ok(value) = number.parse::<f64>() else {
        return Err(bad());
    };
    if !value.is_finite() {
        return Err(bad());
    }
    Ok((!pixels_per_unit.is_nan()).then_some(value * pixels_per_unit))
}

/// `"12.5mm"` → `("12.5", "mm")`. Units never contain digits, `.` or `-`, so
/// the split is the first trailing run of ASCII letters and `%`.
fn split_unit(text: &str) -> (&str, &str) {
    let unit_len = text
        .bytes()
        .rev()
        .take_while(|b| b.is_ascii_alphabetic() || *b == b'%')
        .count();
    text.split_at(text.len() - unit_len)
}

/// The width and height of `viewBox="min-x min-y width height"`.
fn parse_view_box(text: &str) -> Result<(f64, f64), SvgSizeError> {
    let mut numbers = text
        .split(|c: char| c.is_ascii_whitespace() || c == ',')
        .filter(|part| !part.is_empty())
        .map(|part| part.parse::<f64>().ok().filter(|n| n.is_finite()));
    let (Some(_), Some(_), Some(Some(width)), Some(Some(height)), None) = (
        numbers.next().filter(Option::is_some),
        numbers.next().filter(Option::is_some),
        numbers.next(),
        numbers.next(),
        numbers.next(),
    ) else {
        return Err(SvgSizeError::BadViewBox);
    };
    if width > 0.0 && height > 0.0 {
        Ok((width, height))
    } else {
        Err(SvgSizeError::BadViewBox)
    }
}

/// Rounds to whole pixels: at least 1 (a side that rounds to 0 is an error)
/// and at most `u32::MAX`.
fn whole_pixels(value: f64) -> Result<u32, SvgSizeError> {
    let rounded = value.round();
    if (1.0..=f64::from(u32::MAX)).contains(&rounded) {
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "checked: 1.0 <= rounded <= u32::MAX"
        )]
        return Ok(rounded as u32);
    }
    Err(SvgSizeError::OutOfRange)
}
