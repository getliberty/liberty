//! The asset security suite (M4 Task A14): attacks on the CDN routes, as
//! tests. Who may read an asset is the authz matrix (`assets_authz`).
//!
//! Where an answer is not yet recorded from the hosted CDN, the case names
//! the fixture that will settle it.
//! Upload attacks join with M4 Task A12.
//!
//! # Modules
//!
//! - `traversal`: path traversal and header injection through vanity names
//!   and `dl`.
//! - `ranges`: range abuse.
//! - `probing`: cross-dataset and cross-project hash probing.
//! - `hosts`: `Host:` spoofing.
//! - `active`: active content (SVG, HTML, …) and its headers.
//! - `conditional`: the conditional-request matrix.

mod active;
mod conditional;
mod hosts;
mod probing;
mod ranges;
mod traversal;
