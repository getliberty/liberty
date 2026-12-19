//! Decode under limits never panics, never holds more heap than the decode
//! peak estimate it was admitted with, and never does unbounded work.
//!
//! Each input is probed (`AssetMeta::probe`) and, when the header is
//! readable, a transform at the fuzzed scale is prepared under
//! [`MAX_PIXELS`] (which admits the decode with its estimated peak heap,
//! `peak_bytes`) and the decode it plans is run. Oracles:
//!
//! - the decode's peak heap stays within `peak_bytes`. The workspace forbids
//!   `unsafe`, so no allocator of ours can track a high-water mark: a second
//!   thread samples the live heap of the counting allocator (`stats_alloc`)
//!   while the decode runs, a lower bound of the true peak;
//! - the decoded size is the probed size (up to the EXIF axis swap), at the
//!   planned shrink;
//! - the number of allocations, a work counter for the decoders' loops,
//!   stays within [`WORK_CAP`]; a loop that allocates nothing is caught by
//!   libFuzzer's `-timeout`.
//!
//! The probe's animation flag is not compared: `decode` reads the first
//! frame only.
//!
//! Run: `cargo fuzz run image_decode fuzz/corpus/image_decode fuzz/seeds/image_decode --
//! -timeout=10 -rss_limit_mb=1024`. Seeds (`fuzz/seeds/image_decode/`, first
//! byte the `shrink` selector, then the file): `jpeg-decoy-frame-after-stuffing`
//! is the security review's C3 file at 512² (a decoy frame header behind
//! `FF 00` stuffing; built by `jpeg_decoy_frame_after_stuffing` in
//! `crates/liberty-image/tests/it/decode_safety/bomb_files.rs`).
#![no_main]

use std::alloc::System;
use std::sync::atomic::{AtomicBool, Ordering};

use arbitrary::Arbitrary;
use liberty_image::exec::{Action, AssetMeta, ExecOptions, decode, prepare};
use liberty_image::params::TransformParams;
use stats_alloc::{INSTRUMENTED_SYSTEM, Region, StatsAlloc};

#[global_allocator]
static COUNTER: &StatsAlloc<System> = &INSTRUMENTED_SYSTEM;

/// The pixel limit of a fuzzed decode: small enough that a header claiming
/// the largest image within it still decodes quickly.
const MAX_PIXELS: u64 = 1 << 22;

/// The most allocations handling one input may make.
const WORK_CAP: usize = 1 << 20;

#[derive(Debug, Arbitrary)]
struct Input<'a> {
    /// Selects the requested scale: 1, 1/2, 1/4 or 1/8 of the width.
    shrink: u8,
    bytes: &'a [u8],
}

/// Bytes allocated and not yet freed, process-wide: a lower bound, never
/// more than the true live heap. `stats_alloc` already counts a
/// `realloc`'s growth in `bytes_allocated` and its shrink in
/// `bytes_deallocated` (`bytes_reallocated` repeats them and is not added).
/// One snapshot loads the allocated total before the freed one, so a free
/// between the two loads can only lower the reading (reading them the
/// other way round over-reports by whatever another thread allocates in
/// between, which a loaded machine makes megabytes). A block allocated
/// and freed between the loads can make the difference negative: that
/// snapshot is torn, and the next one is taken.
fn live() -> usize {
    loop {
        let stats = COUNTER.stats();
        if let Some(held) = stats.bytes_allocated.checked_sub(stats.bytes_deallocated) {
            return held;
        }
    }
}

/// Runs `work`, returning its result and the highest live heap sampled
/// above the heap before it started.
fn peak_heap_during<T: Send>(work: impl FnOnce() -> T + Send) -> (T, u64) {
    let baseline = live();
    let done = AtomicBool::new(false);
    let mut peak = baseline;
    let out = std::thread::scope(|scope| {
        let worker = scope.spawn(|| {
            let out = work();
            done.store(true, Ordering::Release);
            out
        });
        while !done.load(Ordering::Acquire) {
            peak = peak.max(live());
        }
        worker.join().expect("the decode panicked")
    });
    (out, (peak.saturating_sub(baseline)) as u64)
}

libfuzzer_sys::fuzz_target!(|input: Input<'_>| {
    let region = Region::new(COUNTER);
    let Ok(meta) = AssetMeta::probe(input.bytes) else {
        return;
    };
    if !meta.format.is_decodable() || meta.width == 0 || meta.height == 0 {
        return;
    }
    let options = ExecOptions {
        max_input_pixels: MAX_PIXELS,
        ..ExecOptions::default()
    };
    let width = (meta.width >> (input.shrink % 4)).max(1);
    // `q` keeps a full-size request from being served as the original.
    let params = TransformParams::parse(&format!("w={width}&q=80")).expect("a valid query");
    let Ok(prepared) = prepare(&params, &meta, None, &options) else {
        // Over the pixel limit or the decode budget: a typed refusal.
        return;
    };
    let Action::Render {
        shrink, peak_bytes, ..
    } = prepared.action
    else {
        return;
    };
    let (decoded, peak) = peak_heap_during(|| decode(input.bytes, meta.format, shrink, MAX_PIXELS));
    assert!(
        peak <= peak_bytes,
        "decode held {peak} bytes, over its estimate of {peak_bytes}: {meta:?} at 1/{shrink}"
    );
    if let Ok(decoded) = decoded {
        let full = decoded.full;
        assert!(
            full == (meta.width, meta.height) || full == (meta.height, meta.width),
            "probed {}x{}, decoded {full:?}",
            meta.width,
            meta.height
        );
        let expected = (
            full.0.div_ceil(decoded.shrink),
            full.1.div_ceil(decoded.shrink),
        );
        let got = (decoded.image.width(), decoded.image.height());
        assert_eq!(got, expected, "decoded at 1/{}", decoded.shrink);
    }
    let used = region.change();
    assert!(
        used.allocations <= WORK_CAP,
        "made {} allocations for one input (cap {WORK_CAP})",
        used.allocations
    );
});
