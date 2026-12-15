//! End-to-end integration tests for `liberty serve` background workers
//! (release scheduler, history maintenance, blob GC, access revalidation
//! across two nodes, and graceful SIGTERM drain, during startup too).

pub(crate) mod harness;
mod revocation;
mod serve;
mod signal;
mod telemetry;
