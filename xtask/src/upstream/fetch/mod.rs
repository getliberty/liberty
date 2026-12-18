//! The generic fetchers: one per [`super::Fetch`] kind, written once for
//! every suite.
//!
//! - `download`: bounded downloads, checksums and writing what was downloaded.
//! - `git`: git checkouts of a pinned commit, and the commit of a remote's `HEAD`.
//! - `github`: GitHub releases: the pinned asset of a release, and the latest release tag.
//! - `kind`: dispatch on the `Fetch` kind of a pin, and what a fetch reports.

mod download;
mod git;
mod github;
mod kind;

pub use download::{download, sha256_hex, verify_sha256, write_file};
pub use kind::{FetchReport, fetch, latest};
