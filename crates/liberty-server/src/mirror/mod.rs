//! Live continuous one-way Content Lake mirror (Shadow Mode daemon).
//!
//! Architecture:
//! - `config`: config, redacted token carrier, run report, and safe error categories.
//! - `client`: SSRF-safe DNS-pinned outbound HTTP(S) client (reuses webhook
//!   `NetworkPolicy` + `pinned_client`, zero redirects, strict origin scoping).
//! - `sse`: bounded streaming SSE frame reader and `liberty-wire` event decoder.
//! - `group`: contiguous transaction-group accumulator and document metadata decoding.
//! - `assets`: SHA-1/size verified asset binary downloader & deduplicating blob sync.
//! - `attempts`: the backoff, and how many reconnects a `--once` run makes.
//! - `baseline`: bounded NDJSON baseline importer with concurrent SSE buffering.
//! - `engine` / `stream` / `reconnect`: zero-gap bootstrap, overlap reconciliation,
//!   transaction commits, continuous auto-reconnect loop (`Last-Event-ID` +
//!   `welcomeback`), and graceful shutdown.
//!
//! Human review: SSRF boundaries, credential handling, atomic checkpointing,
//! and fail-closed resume semantics.

pub(crate) mod assets;
mod attempts;
pub(crate) mod baseline;
pub(crate) mod client;
pub(crate) mod config;
pub(crate) mod engine;
pub(crate) mod group;
pub(crate) mod reconnect;
pub(crate) mod sse;
pub(crate) mod stream;

pub(crate) use config::{
    AssetSyncMode, DEFAULT_API_VERSION, MirrorConfig, MirrorError, MirrorRunMode, MirrorRunReport,
    SOURCE_TOKEN_ENV, SourceToken, redact,
};
pub(crate) use engine::run_mirror;
