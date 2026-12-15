//! The shared test harness: spawn a server on an ephemeral port and talk to
//! it over real HTTP with any `Host` header, capture what it recorded
//! (`telemetry`: metric recordings, spans and events), seed the
//! credentials a test needs (`seed`), and a key provider over a key file
//! (`keys`).
//!
//! # Invariants
//!
//! - Dev-only: every other crate takes it as a `[dev-dependencies]` entry.
//! - The one harness every integration test uses (`tests/it/main.rs`).
//! - Failures panic (`expect`) by design: a harness failure must fail the
//!   calling test at the call site.

#![warn(missing_docs)]
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::todo,
    clippy::unimplemented
)]

#[expect(clippy::expect_used, reason = "a harness failure must fail the test")]
mod client;
#[expect(clippy::expect_used, reason = "a harness failure must fail the test")]
mod collector;
#[expect(clippy::expect_used, reason = "a harness failure must fail the test")]
mod keys;
#[expect(clippy::expect_used, reason = "a harness failure must fail the test")]
mod seed;
#[expect(clippy::expect_used, reason = "a harness failure must fail the test")]
mod server;
#[expect(clippy::expect_used, reason = "a harness failure must fail the test")]
mod state;
mod telemetry;
#[expect(clippy::expect_used, reason = "a harness failure must fail the test")]
mod tls;

pub use client::{TestResponse, TestStream};
pub use collector::{HttpCollector, HttpExport};
pub use keys::key_provider;
pub use seed::seed_robot_token;
pub use server::{TestServer, spawn_server, spawn_server_over};
pub use state::{
    TEST_LIMITS, builder_with_store, offline_builder, offline_state, state_with_store,
};
pub use telemetry::{
    CapturedEvent, CapturedSpan, CapturingRecorder, Instrument, Recording, TraceCapture, canary,
    saturate_compute,
};
pub use tls::{STREAMS_PAST_HTTP1_CAP, TestTls};
