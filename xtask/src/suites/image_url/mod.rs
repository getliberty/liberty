//! The `image-url` suite (`@sanity/image-url`'s own expected URL outputs,
//! read by `liberty-image`'s `CdnPath` + `TransformParams` in strict
//! mode) in the `conformance` stage.
//!
//! `discover` reads the expected URLs from the pinned checkout's tests and
//! snapshots (`classify` sorts a file's literals, `literal` is the little
//! TypeScript it needs), `judge` decides
//! one case, `run` is the [`crate::suites::Suite`] implementation.
//!
//! - `classify`: sorting the string literals of one test source file into expected URLs and builder
//!   inputs; anything else that looks like a CDN URL is an error, so an upstream bump that moves an
//!   expected URL somewhere this reader does not look fails discovery instead of dropping cases.
//! - `discover`: discovery: the URL outputs the pinned `@sanity/image-url` tests expect, read from
//!   its sources (never a hand list):.
//! - `judge`: judging one expected URL: Liberty must read every part of it exactly, as upstream's
//!   own `toBe`/`toMatchSnapshot` compare the whole string.
//! - `literal`: just enough TypeScript to read the expected values of the pinned tests.
//! - `run`: the `Suite` implementation of the `image-url` suite.

mod classify;
mod discover;
mod judge;
mod literal;
mod run;

pub use run::ImageUrl;
