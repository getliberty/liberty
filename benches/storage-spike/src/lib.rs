//! The storage spike's synthetic Sanity-shaped document generator, shared
//! with `benches/read-path` so there is one generator for every benchmark.

#![expect(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    reason = "throwaway benchmark: counts and latencies are far below the lossy ranges"
)]

pub mod generate;
mod progress;
pub mod stats;

pub use progress::progress;
