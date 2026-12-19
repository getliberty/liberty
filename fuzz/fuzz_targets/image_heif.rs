//! The HEIF header walker (AVIF, HEIC) never panics, never does unbounded
//! work and keeps its facts consistent.
//!
//! Each input is an `ftyp` box with a fuzzed brand (one of the HEIF brands
//! or a bare `mif1`, so the walker always runs) followed by the fuzzed
//! boxes, probed with `AssetMeta::probe`. Oracles:
//!
//! - the probe returns: a sized AVIF/HEIC, an unreadable header (an
//!   `Other` asset with its reason), `Other` for a coding that is neither,
//!   or a refused cap (`ExecError::DecoderLimit`); nothing else;
//! - the number of allocations stays within [`WORK_CAP`] (the walker's
//!   tables grow with the `meta` box, which is capped).
//!
//! Run: `cargo fuzz run image_heif fuzz/corpus/image_heif -- -timeout=10 -rss_limit_mb=1024`.
#![no_main]

use std::alloc::System;

use arbitrary::Arbitrary;
use liberty_image::encode::SourceFormat;
use liberty_image::exec::{AssetMeta, ExecError};
use stats_alloc::{INSTRUMENTED_SYSTEM, Region, StatsAlloc};

#[global_allocator]
static COUNTER: &StatsAlloc<System> = &INSTRUMENTED_SYSTEM;

/// The most allocations probing one input may make.
const WORK_CAP: usize = 1 << 16;

/// The major brands tried: AVIF, HEIC, and a bare HEIF image.
const BRANDS: [&[u8; 4]; 3] = [b"avif", b"heic", b"mif1"];

#[derive(Debug, Arbitrary)]
struct Input<'a> {
    /// Selects the major brand.
    brand: u8,
    /// Everything after the `ftyp` box.
    boxes: &'a [u8],
}

libfuzzer_sys::fuzz_target!(|input: Input<'_>| {
    let brand = BRANDS[usize::from(input.brand) % BRANDS.len()];
    let mut bytes = 16u32.to_be_bytes().to_vec();
    bytes.extend_from_slice(b"ftyp");
    bytes.extend_from_slice(brand);
    bytes.extend_from_slice(&[0; 4]);
    bytes.extend_from_slice(input.boxes);

    let region = Region::new(COUNTER);
    match AssetMeta::probe(&bytes) {
        Ok(meta) => match meta.format {
            SourceFormat::Avif | SourceFormat::Heic => {
                assert!(meta.unreadable_header.is_none(), "{meta:?}");
                assert_eq!((meta.frames, meta.animated), (1, false), "{meta:?}");
            }
            SourceFormat::Other => {}
            format => panic!("an ftyp file probed as {format:?}"),
        },
        Err(ExecError::DecoderLimit(_)) => {}
        Err(error) => panic!("unexpected probe error: {error:?}"),
    }
    let used = region.change();
    assert!(
        used.allocations <= WORK_CAP,
        "made {} allocations for one input (cap {WORK_CAP})",
        used.allocations
    );
});
