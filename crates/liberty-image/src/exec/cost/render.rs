//! The render rows of the peak table: what one whole render (decode,
//! resize, orientation, effects, composition, encode) holds at its peak.

use super::{DecodeCost, FIXED_OVERHEAD};
use crate::encode::OutputFormat;
use crate::plan::{Effects, Size, TransformPlan};

/// Resize filter coefficients, bytes per source or output pixel along an
/// axis: Lanczos3 spans 6 source pixels per output pixel (more when
/// downscaling, in proportion), each tap an `f64` and a normalised integer.
const COEFFICIENT_BYTES: u64 = 80;

/// `blur` (a box blur, `fast_blur`), bytes per sample of the image: the
/// blurred copy and one intermediate pass (measured 2.0).
const BLUR_SAMPLE_BYTES: u64 = 2;

/// `sharp` (an unsharp mask), bytes per sample: two `f32` Gaussian passes
/// and the sharpened copy (measured 9.0).
const SHARPEN_SAMPLE_BYTES: u64 = 9;

/// JPEG output (`jpeg-encoder`, optimised Huffman tables), bytes per RGB
/// pixel: every block's coefficients and the output (measured 9.0–9.4).
const JPEG_PIXEL_BYTES: u64 = 10;

/// PNG output (`png`), bytes per sample: filtered rows, the deflate
/// stream and the output growing by doubling (measured 3.3–3.7).
const PNG_SAMPLE_BYTES: u64 = 4;

/// GIF output (`image`'s `NeuQuant` quantiser), bytes per pixel: the RGBA
/// copy, the index map and the output (measured 10.8–11.7, plus fixed
/// tables).
const GIF_PIXEL_BYTES: u64 = 12;

/// Lossy WebP output (libwebp), bytes per pixel: the YUVA picture and the
/// encoder's token and output buffers. libwebp allocates through the C
/// allocator, outside the Rust heap meter; measured as peak resident
/// memory instead: 14.6 B per pixel over the source at 4000², RGB and
/// RGBA alike.
const WEBP_PIXEL_BYTES: u64 = 15;

/// AVIF output (`ravif`, `rav1e`), bytes per pixel: YUV planes, reference
/// and reconstruction frames and per-tile state (measured 101 per pixel
/// at 0.25 Mpx and 74 at 1 Mpx, above the fixed part).
const AVIF_PIXEL_BYTES: u64 = 100;

/// AVIF encoder state whatever the image size.
const AVIF_FIXED_BYTES: u64 = 4 << 20;

/// Everything that sizes one render's memory, from the plan and the
/// decode it was admitted with.
///
/// The render's stages run one after another, so its peak is the largest
/// stage, each the sum of the buffers alive during it (`D` the decoded
/// image, `R` the resized one, `C` the canvas; per sample unless stated):
///
/// | Stage | Held at the peak |
/// |---|---|
/// | decode | the decoder row (`decoder.rs`), ending with `D` |
/// | resize | `D`; the premultiplied crop (4 B per pixel, with alpha); the vertical pass, crop width × output height; `R`; coefficients |
/// | orientation | `R` and its rotated copy |
/// | effects | `R` and `blur` (2 B) or `sharp` (9 B) |
/// | composition | `R` and `C` |
/// | encode | `C` and the encoder: JPEG 10 B per pixel, PNG 4 B, GIF 12 B per pixel, WebP 15 B per pixel, AVIF 100 B per pixel and 4 MiB |
///
/// Each stage after the decode adds [`FIXED_OVERHEAD`] for tables and row
/// buffers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct RenderShape {
    /// The admitted decode.
    pub(crate) decode: DecodeCost,
    /// The displayed full-resolution size of the source.
    pub(crate) source: Size,
    /// The decoded image has alpha (8-bit RGBA, else RGB).
    pub(crate) alpha: bool,
    /// The full-resolution content the resize reads: the crop window, or
    /// the oriented region.
    pub(crate) content: Size,
    /// The resized size.
    pub(crate) resize: Size,
    /// The effects on the resized image.
    pub(crate) effects: Effects,
    /// The output canvas.
    pub(crate) canvas: Size,
    /// The output format.
    pub(crate) format: OutputFormat,
}

impl RenderShape {
    /// The render of `plan` into `format` after `decode`, for a source of
    /// displayed size `source` (with `alpha`).
    pub(crate) fn new(
        decode: DecodeCost,
        source: Size,
        alpha: bool,
        plan: &TransformPlan,
        format: OutputFormat,
    ) -> Self {
        Self {
            decode,
            source,
            alpha,
            content: plan
                .window
                .map_or(plan.oriented_size(), |window| window.size),
            resize: plan.resize,
            effects: plan.effects,
            canvas: plan.canvas,
            format,
        }
    }

    /// The estimated peak heap of the whole render, in bytes. Saturates
    /// instead of overflowing. O(1).
    pub(crate) fn peak_bytes(&self) -> u64 {
        let shrink = u64::from(self.decode.shrink.max(1));
        let scaled = |side: u32| u64::from(side).div_ceil(shrink);
        let area = |size: Size| u64::from(size.width).saturating_mul(u64::from(size.height));
        let channels: u64 = if self.alpha { 4 } else { 3 };
        let decoded = scaled(self.source.width).saturating_mul(scaled(self.source.height));
        let held = decoded.saturating_mul(channels);
        let (crop_w, crop_h) = (scaled(self.content.width), scaled(self.content.height));
        let (out_w, out_h) = (u64::from(self.resize.width), u64::from(self.resize.height));
        let resized = area(self.resize).saturating_mul(channels);
        let unchanged = crop_w.saturating_mul(crop_h) == decoded && area(self.resize) == decoded;
        let resize = if unchanged {
            held
        } else {
            let premultiplied = if self.alpha {
                crop_w.saturating_mul(crop_h).saturating_mul(4)
            } else {
                0
            };
            // The vertical pass runs on stored pixels; the plan's axes may
            // be swapped against them, so the larger pairing bounds it.
            let pass = crop_w
                .saturating_mul(out_h)
                .max(crop_h.saturating_mul(out_w))
                .saturating_mul(channels);
            let coefficients = (crop_w + crop_h + out_w + out_h).saturating_mul(COEFFICIENT_BYTES);
            held.saturating_add(premultiplied)
                .saturating_add(pass)
                .saturating_add(resized)
                .saturating_add(coefficients)
        };
        let orientation = resized.saturating_mul(2);
        let effects = resized.saturating_add(effect_bytes(self.effects, resized));
        let canvas_pixels = area(self.canvas);
        let out_channels: u64 = if self.alpha_output() { 4 } else { 3 };
        let canvas = canvas_pixels.saturating_mul(out_channels);
        let composition = resized.saturating_add(canvas);
        let encode = canvas.saturating_add(self.encoder_bytes(canvas_pixels, out_channels));
        let stages = [resize, orientation, effects, composition, encode]
            .into_iter()
            .fold(0, u64::max)
            .saturating_add(FIXED_OVERHEAD);
        stages.max(self.decode.peak_bytes)
    }

    /// The output keeps transparency (else `compose` flattens onto white).
    fn alpha_output(&self) -> bool {
        self.format.supports_alpha()
    }

    /// The encoder's own buffers for a canvas of `pixels` pixels of
    /// `channels` samples.
    fn encoder_bytes(&self, pixels: u64, channels: u64) -> u64 {
        match self.format {
            OutputFormat::Jpeg { .. } => pixels.saturating_mul(JPEG_PIXEL_BYTES),
            OutputFormat::Png => pixels
                .saturating_mul(channels)
                .saturating_mul(PNG_SAMPLE_BYTES),
            OutputFormat::Gif => pixels.saturating_mul(GIF_PIXEL_BYTES),
            OutputFormat::Webp => pixels.saturating_mul(WEBP_PIXEL_BYTES),
            OutputFormat::Avif => pixels
                .saturating_mul(AVIF_PIXEL_BYTES)
                .saturating_add(AVIF_FIXED_BYTES),
            OutputFormat::Json => 0,
        }
    }
}

/// The effects' buffers besides the image of `samples` bytes: `blur`
/// and `sharp` run one after the other, so the larger counts.
fn effect_bytes(effects: Effects, samples: u64) -> u64 {
    let blur = if effects.blur.is_some() {
        BLUR_SAMPLE_BYTES
    } else {
        0
    };
    let sharpen = if effects.sharpen.is_some() {
        SHARPEN_SAMPLE_BYTES
    } else {
        0
    };
    samples.saturating_mul(blur.max(sharpen))
}
