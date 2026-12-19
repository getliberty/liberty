//! What the benchmarks under `benches/` share, so each fact has one home.
//!
//! - [`foreign`]: whether other work disturbed a timed run (the CPU of
//!   every process outside the benchmark and its database, sampled once a
//!   second). `read-path` and `write-path` both gate on it.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![expect(
    clippy::cast_precision_loss,
    reason = "sample counts are far below 2^52"
)]

pub mod foreign;
