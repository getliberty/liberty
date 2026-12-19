//! Asset HTTP benchmarks (M4 workloads H1-H4: warm hit, cold transform,
//! original passthrough with a range, upload), timed with `hdrhistogram`
//! against imgproxy on the same machine.
//!
//! Owner: M4 Task A7 (workloads from wave 2 on). A0 created this crate as
//! a compiling skeleton so that the workspace member and its manifest
//! exist before wave 1; running it says so and fails.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod report;
mod workloads;

// Layering edge declared before first use (the latency histograms).
use hdrhistogram as _;

fn main() -> anyhow::Result<()> {
    anyhow::bail!(
        "assets-http has no workloads yet: they land with M4 Task A7 \
         (docs/performance.md)"
    )
}
