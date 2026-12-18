//! Dispatch on the [`Fetch`] kind of a pin, and what a fetch reports.

use camino::Utf8Path;

use super::{git, github};
use crate::upstream::{Fetch, Pin};

/// What a fetch learned that the caller should report.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FetchReport {
    /// Parts of the suite that could not be fetched; affected cases fail with the cause.
    pub warnings: Vec<String>,
}

/// Fetches `pin` into the checkout directory `dir`.
pub fn fetch(pin: &Pin, dir: &Utf8Path) -> anyhow::Result<()> {
    match &pin.source {
        Fetch::GithubReleaseAsset { name, sha256 } => {
            github::release_asset(&pin.repo, &pin.rev, name, sha256, dir)
        }
        Fetch::GitRev => git::checkout(&pin.repo, &pin.rev, dir),
    }
}

/// The newest upstream revision of `pin`'s repository, as its fetch kind
/// names revisions: the latest release tag, or the commit of `HEAD`.
pub fn latest(pin: &Pin) -> anyhow::Result<String> {
    match &pin.source {
        Fetch::GithubReleaseAsset { .. } => github::latest_release_tag(&pin.repo),
        Fetch::GitRev => git::remote_head(&pin.repo),
    }
}
