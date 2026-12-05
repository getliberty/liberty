//! Decompression and image bombs (the corpus: `bomb_files.rs`).
//!
//! The probe records a bomb's facts and refuses nothing it can describe
//! (uploads are stored, as Sanity stores them); a transform or decode is
//! refused from the header, before allocating pixels. Every test checks the
//! typed outcome and that the heap stayed small.

use bytes::Bytes;
use liberty_core::Limits;
use liberty_image::encode::SourceFormat;
use liberty_image::exec::{
    Action, AssetMeta, ExecError, ExecOptions, Prepared, decode, prepare, transform,
};
use liberty_image::params::TransformParams;

use super::bomb_files::{
    gif_bomb, gif_frame_bomb, jpeg_bomb, jpeg_decoy_frame_after_stuffing, png_bomb, tiff_strip_bomb,
};
use super::layouts::gif_frame_over_screen;
use super::meter::peak_heap_during;

/// What refusing a bomb may cost: header parsing and decoder tables only.
const REFUSAL_HEAP: usize = 1 << 20;

/// The probe's facts about `bytes` and `query` prepared under `options`,
/// both within [`REFUSAL_HEAP`].
fn header_only(
    bytes: &[u8],
    query: &str,
    options: &ExecOptions,
) -> (AssetMeta, Result<Prepared, ExecError>) {
    let ((meta, prepared), peak) = peak_heap_during(|| {
        let meta = AssetMeta::probe(bytes).expect("the probe records the facts");
        let params = TransformParams::parse(query).unwrap();
        let prepared = prepare(&params, &meta, None, options);
        (meta, prepared)
    });
    assert!(
        peak <= REFUSAL_HEAP,
        "a header-only answer held {peak} bytes of heap (allowed {REFUSAL_HEAP})"
    );
    (meta, prepared)
}

/// The error of decoding `bytes` of `format` at full size under `options`,
/// refused within [`REFUSAL_HEAP`].
fn refused_decode(bytes: &[u8], format: SourceFormat, options: &ExecOptions) -> ExecError {
    let (decoded, peak) =
        peak_heap_during(|| decode(bytes, format, 1, options.max_input_pixels).map(drop));
    assert!(
        peak <= REFUSAL_HEAP,
        "refusing a decode held {peak} bytes of heap (allowed {REFUSAL_HEAP})"
    );
    decoded.expect_err("the decode is refused")
}

#[test]
fn bomb_corpus_png_zlib_expansion_is_refused_before_allocation() {
    // 12000×12000 = 144 Mpx is within the pixel limit, but as 16-bit RGBA it
    // would inflate to 1.15 GB, plus its 8-bit copy: over the decode budget.
    let bomb = png_bomb(12_000, 12_000, 16, 6);
    assert!(bomb.len() < 8 << 10, "the bomb is {} bytes", bomb.len());
    let options = ExecOptions::default();
    let (meta, prepared) = header_only(&bomb, "w=100", &options);
    assert_eq!(meta.layout.bit_depth, 16);
    let refused = prepared.expect_err("the decode does not fit the budget");
    for error in [refused, refused_decode(&bomb, SourceFormat::Png, &options)] {
        assert!(
            matches!(error, ExecError::MemoryLimit { needed, limit }
                if limit > options.max_input_pixels * 4 && needed > 12_000 * 12_000 * 12),
            "{error:?}"
        );
    }
}

#[test]
fn bomb_corpus_huge_dimensions_header_is_refused_before_decoding() {
    // The probe records the size (the upload is stored); a transform and
    // a decode are refused.
    let bomb = png_bomb(100_000, 100_000, 8, 2);
    let options = ExecOptions::default();
    let (meta, resized) = header_only(&bomb, "w=100", &options);
    assert_eq!((meta.width, meta.height), (100_000, 100_000));
    let refused = resized.expect_err("over the pixel limit");
    for error in [refused, refused_decode(&bomb, SourceFormat::Png, &options)] {
        assert!(
            matches!(
                error,
                ExecError::TooLarge {
                    width: 100_000,
                    height: 100_000,
                    ..
                }
            ),
            "{error:?}"
        );
    }
}

#[test]
fn bomb_corpus_gif_many_frames_is_served_as_a_static_first_frame() {
    // No frame limit: many small frames are an ordinary animation.
    let options = ExecOptions::default();
    let many = gif_bomb(5_000, 1, 1);
    let (meta, original) = header_only(&many, "", &options);
    assert_eq!((meta.animated, meta.frames), (true, 5_000));
    assert_eq!(original.unwrap().action, Action::Passthrough);

    // Three frames of 10000×10000: 300 Mpx over all frames, over the
    // limit, so even the untransformed request gets the first frame only.
    let large = gif_bomb(3, 10_000, 10_000);
    let (meta, original) = header_only(&large, "", &options);
    assert_eq!(meta.frames, 3);
    assert!(
        matches!(original.unwrap().action, Action::Render { .. }),
        "an animation over the limit is rendered as a still"
    );

    // The same rule at a small limit, rendered: 3 frames of 100×100.
    let small = Bytes::from(gif_bomb(3, 100, 100));
    let options = ExecOptions {
        max_input_pixels: 29_999,
        ..ExecOptions::default()
    };
    let (prepared, body) = transform(&small, &TransformParams::default(), None, &options).unwrap();
    assert_ne!(prepared.action, Action::Passthrough);
    let still = AssetMeta::probe(&body).unwrap();
    assert_eq!((still.width, still.height, still.frames), (100, 100, 1));
}

#[test]
fn bomb_corpus_tiff_strip_bomb_is_refused() {
    // 50 M rows of one pixel: within the pixel limit, but each strip table
    // would be 200 MB.
    let bomb = tiff_strip_bomb(50_000_000);
    let max_pixels = Limits::DEFAULT.image.max_input_pixels;
    let ((probe, decoded), peak) = peak_heap_during(|| {
        (
            AssetMeta::probe(&bomb),
            decode(&bomb, SourceFormat::Tiff, 1, max_pixels),
        )
    });
    assert!(peak <= REFUSAL_HEAP, "held {peak} bytes before refusing");
    for error in [probe.map(drop), decoded.map(drop)] {
        let error = error.expect_err("the codec refuses the tag table");
        assert!(matches!(error, ExecError::DecoderLimit(_)), "{error:?}");
    }
}

#[test]
fn jpeg_header_over_pixel_cap_never_reaches_jpeg_decoder() {
    let options = ExecOptions::default();
    for (width, height) in [(65_000, 65_000), (17_000, 17_000)] {
        let bomb = jpeg_bomb(width, height);
        let (_, resized) = header_only(&bomb, "w=100", &options);
        let refused = resized.expect_err("over the pixel limit");
        for error in [refused, refused_decode(&bomb, SourceFormat::Jpeg, &options)] {
            assert!(
                matches!(error, ExecError::TooLarge { width: w, height: h, .. }
                    if (w, h) == (u32::from(width), u32::from(height))),
                "{error:?}"
            );
        }
    }
}

#[test]
fn bomb_corpus_gif_frame_larger_than_the_screen_is_refused_before_decoding() {
    // 40 bytes: a 1×1 screen whose one frame descriptor is 60000×60000,
    // which `image` would read into a 14 GB RGBA frame buffer.
    let bomb = gif_frame_bomb(60_000, 60_000);
    let (meta, prepared) = header_only(&bomb, "w=1&q=80", &ExecOptions::default());
    assert_eq!((meta.width, meta.height), (1, 1));
    assert!(
        matches!(prepared, Err(ExecError::MemoryLimit { needed, .. }) if needed > 60_000 * 60_000 * 5),
        "{prepared:?}"
    );
    let max_pixels = Limits::DEFAULT.image.max_input_pixels;
    let (decoded, peak) = peak_heap_during(|| decode(&bomb, SourceFormat::Gif, 1, max_pixels));
    assert!(peak <= REFUSAL_HEAP, "held {peak} bytes before refusing");
    assert!(
        matches!(decoded, Err(ExecError::MemoryLimit { .. })),
        "{decoded:?}"
    );
}

#[test]
fn gif_frame_outside_the_screen_is_clipped_to_the_screen() {
    // `image` reads the whole frame, then keeps the part on the screen.
    let gif = Bytes::from(gif_frame_over_screen(4, 50));
    let params = TransformParams::parse("q=80&fm=png").unwrap();
    let (_, body) = transform(&gif, &params, None, &ExecOptions::default()).unwrap();
    let png = image::load_from_memory(&body).unwrap();
    assert_eq!((png.width(), png.height()), (4, 4));
}

#[test]
fn jpeg_decoy_frame_header_does_not_size_the_decode() {
    // The reviewer's file: 3000² progressive CMYK holds about 72 MB of
    // coefficients at any shrink; sized from the decoy it was 2 MB.
    let mut real = Vec::new();
    let mut encoder = jpeg_encoder::Encoder::new(&mut real, 90);
    encoder.set_progressive(true);
    encoder
        .encode(
            &vec![90; 3000 * 3000 * 4],
            3000,
            3000,
            jpeg_encoder::ColorType::Cmyk,
        )
        .unwrap();
    let hostile = jpeg_decoy_frame_after_stuffing(&real);
    let max_pixels = Limits::DEFAULT.image.max_input_pixels;
    let cost = |bytes: &[u8]| {
        let meta = AssetMeta::probe(bytes).unwrap();
        assert_eq!(meta.unreadable_header, None);
        meta.admit_decode(8, max_pixels).unwrap()
    };
    let (hostile, real) = (cost(&hostile), cost(&real));
    assert_eq!(hostile, real);
    assert!(hostile.peak_bytes > 3000 * 3000 * 8, "{hostile:?}");
}
