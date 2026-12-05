//! Sanity-compatible image transformation engine and upload metadata, as
//! pure functions over bytes (a port of the Sanity image CDN).
//!
//! Stored image bytes plus Sanity-compatible transform parameters
//! (`?w=…&h=…&fit=…`) become output bytes and a content type. The pipeline
//! has four stages, each in its own module:
//!
//! 1. [`params`]: parse the query string (`w`, `h`, `fit`, `crop`, `rect`, …)
//!    into typed [`params::TransformParams`] (typed `ParamError`, lenient or
//!    strict per [`compat::CompatPolicy`]); CDN paths (`CdnPath`,
//!    `/images/<projectId>/<dataset>/<hash>-<w>x<h>.<ext>[/<vanity>]`) are
//!    core's, re-exported.
//! 2. [`plan`]: `plan(&params, source_size, limits, &compat)` resolves
//!    parameters and source dimensions into a deterministic integer
//!    [`plan::TransformPlan`] (source region, crop window, output size,
//!    canvas).
//! 3. [`encode`]: choose the output format (`select_format`: `fm`,
//!    `auto=format` + `Accept`) and its `quality`.
//! 4. [`exec`]: `AssetMeta::probe`, `prepare` (no bytes needed; the
//!    cache key on demand) and `execute` (decode, crop, resize, effects,
//!    encode); `transform` runs all three.
//!
//! [`metadata`]: `extract(bytes, &meta, wants, max_pixels)` → dimensions, alpha,
//! LQIP, `BlurHash`, `ThumbHash`, palette. [`compat`] holds the
//! [`compat::CompatPolicy`]: every guess about hosted-CDN behaviour that a
//! recorded fixture has not settled yet, in one place.
//!
//! # Boundaries
//!
//! - I/O-free (`[package.metadata.liberty] io-free = true`, enforced by
//!   tidy `io-free-crate`): no tokio, object store, SQL or HTTP types; the
//!   I/O side (blob storage, catalog, serving, uploads) is
//!   `liberty-assets`, which calls this crate.
//! - Depends only on `liberty-core` among internal crates; budgets come
//!   from `liberty_core::Limits::DEFAULT.image`.
//!
//! Invariants: plans never exceed `PlanLimits` (property-tested); serving
//! the original never decodes pixels.
//!
//! # Testing
//!
//! `cargo nextest run -p liberty-image`; benchmark with
//! `cargo bench -p liberty-image --bench transform`.
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::todo,
    clippy::unimplemented
)]

pub mod compat;
pub mod encode;
pub mod exec;
pub mod metadata;
pub mod params;
pub mod plan;

// Layering edges declared before first use; delete a line once the crate uses that dependency.
