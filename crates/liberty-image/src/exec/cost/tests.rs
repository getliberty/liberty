//! The peak table's unit tests: decoder rows, admission and shrinks.

use super::{DecodeShape, FIXED_OVERHEAD, PixelLayout};
use crate::encode::SourceFormat;
use crate::exec::ExecError;
use crate::exec::pixels::{Coding, McuShape};

#[test]
fn chroma_subsampling_shrinks_the_coefficients() {
    let yuv420 = McuShape {
        width: 2,
        height: 2,
        blocks: 6,
    };
    let coefficients = |mcu| {
        jpeg(3, Coding::JpegProgressive(mcu)).peak_bytes(8)
            - jpeg(3, Coding::JpegSequential(mcu)).peak_bytes(8)
    };
    // 8000² at 4:2:0: 1.5 blocks per 64 pixels, 128 B each.
    assert_eq!(coefficients(yuv420), 1_500_000 * 128);
    assert_eq!(coefficients(mcu(3)), 3_000_000 * 128);
}

/// A 4:4:4 MCU of `channels` components.
fn mcu(channels: u8) -> McuShape {
    McuShape {
        width: 1,
        height: 1,
        blocks: channels,
    }
}

fn jpeg(channels: u8, coding: Coding) -> DecodeShape {
    DecodeShape {
        format: SourceFormat::Jpeg,
        width: 8000,
        height: 8000,
        layout: PixelLayout {
            channels,
            bit_depth: 8,
            coding,
        },
    }
}

#[test]
fn progressive_coefficients_do_not_shrink() {
    let blocks = 1000 * 1000 * 4;
    let progressive = jpeg(4, Coding::JpegProgressive(mcu(4))).peak_bytes(8);
    let baseline = jpeg(4, Coding::JpegSequential(mcu(4))).peak_bytes(8);
    assert_eq!(progressive - baseline, blocks * 128);
}

#[test]
fn lossless_jpeg_gets_no_shrink_credit() {
    let grey = jpeg(1, Coding::JpegLossless);
    assert_eq!(grey.peak_bytes(8), grey.peak_bytes(1));
    // 64 Mpx × (6 B scan + 1 B output + 3 B RGB copy).
    assert_eq!(grey.peak_bytes(1), 64_000_000 * 10 + FIXED_OVERHEAD);
    let cost = grey.admit(8, u64::MAX).unwrap();
    assert_eq!(cost.shrink, 1, "the decoder ignores the scale");
    assert!(matches!(
        grey.admit(8, grey.peak_bytes(1) - 1),
        Err(ExecError::MemoryLimit { .. })
    ));
}

#[test]
fn coefficients_queued_for_worker_threads_count_above_128_px_output() {
    let shape = jpeg(3, Coding::JpegSequential(mcu(3)));
    let narrow = DecodeShape {
        width: 1024,
        height: 768,
        ..shape
    };
    let queue = 1024 * 768 * 3 / 64 * 128;
    // 1024 px at 1/8 is 128 px wide: decoded on the calling thread.
    let planes_and_output = |shrink: u64| (1024 / shrink) * (768 / shrink) * 3 * 2;
    assert_eq!(narrow.peak_bytes(8), planes_and_output(8) + FIXED_OVERHEAD);
    assert_eq!(
        narrow.peak_bytes(4),
        planes_and_output(4) + queue + FIXED_OVERHEAD
    );
}

#[test]
fn baseline_jpeg_shrinks_on_load_until_it_fits() {
    let shape = jpeg(3, Coding::JpegSequential(mcu(3)));
    let full = shape.peak_bytes(1);
    let half = shape.peak_bytes(2);
    // 8000² RGB: the planes and the output shrink by 4 (6 → 1.5 B per
    // pixel); the queued coefficients (6 B) do not.
    assert_eq!(full - half, 64_000_000 * 9 / 2);
    let cost = shape.admit(1, half).unwrap();
    assert_eq!((cost.shrink, cost.peak_bytes), (2, half));
    assert_eq!(shape.admit(4, full).unwrap().shrink, 4, "never sharper");
}

#[test]
fn over_budget_at_every_shrink_is_refused() {
    let shape = jpeg(4, Coding::JpegProgressive(mcu(4)));
    let error = shape.admit(1, 64 << 20).unwrap_err();
    assert!(
        matches!(error, ExecError::MemoryLimit { needed, limit }
            if needed == shape.peak_bytes(8) && limit == 64 << 20),
        "{error:?}"
    );
    let png = DecodeShape {
        format: SourceFormat::Png,
        ..shape
    };
    assert!(
        png.admit(8, png.peak_bytes(1) - 1).is_err(),
        "PNG cannot shrink"
    );
}

#[test]
fn gif_frames_larger_than_the_screen_count() {
    let gif = |largest_frame| DecodeShape {
        format: SourceFormat::Gif,
        width: 1,
        height: 1,
        layout: PixelLayout {
            channels: 4,
            bit_depth: 8,
            coding: Coding::Gif { largest_frame },
        },
    };
    assert_eq!(gif(1).peak_bytes(1), 5 + 4 + FIXED_OVERHEAD);
    assert_eq!(
        gif(4_000_000).peak_bytes(1),
        20_000_000 + 4 + FIXED_OVERHEAD
    );
}

#[test]
fn rgb8_needs_no_copy() {
    let shape = |channels, bit_depth| DecodeShape {
        format: SourceFormat::Png,
        width: 1000,
        height: 1000,
        layout: PixelLayout {
            channels,
            bit_depth,
            coding: Coding::Plain,
        },
    };
    let bytes = |channels, bit_depth| shape(channels, bit_depth).peak_bytes(1) - FIXED_OVERHEAD;
    assert_eq!(bytes(3, 8), 3_000_000);
    assert_eq!(bytes(4, 8), 4_000_000);
    assert_eq!(bytes(1, 8), 4_000_000);
    assert_eq!(bytes(3, 16), 9_000_000);
    assert_eq!(bytes(2, 16), 8_000_000);
}
