//! GitHub releases: the pinned asset of a release, and the latest release tag.

use anyhow::Context as _;
use camino::Utf8Path;

use super::download::{download, verify_sha256, write_file};
use crate::upstream::{FileName, Revision, Sha256};

/// Downloads asset `name` of the release `rev` of `repo` into `dir/<name>`,
/// verified against `sha256`.
pub(super) fn release_asset(
    repo: &str,
    rev: &Revision,
    name: &FileName,
    sha256: &Sha256,
    dir: &Utf8Path,
) -> anyhow::Result<()> {
    let url = format!("https://github.com/{repo}/releases/download/{rev}/{name}");
    let bytes = download(&url)?;
    verify_sha256(&bytes, sha256.as_str()).with_context(|| format!("verifying {url}"))?;
    write_file(&dir.join(name.as_str()), &bytes)
}

/// The tag of the newest GitHub release of `repo` (`owner/name`).
pub(super) fn latest_release_tag(repo: &str) -> anyhow::Result<String> {
    #[derive(serde::Deserialize)]
    struct Release {
        tag_name: String,
    }
    let url = format!("https://api.github.com/repos/{repo}/releases/latest");
    let release: Release = ureq::get(&url)
        .call()
        .with_context(|| format!("querying {url}"))?
        .into_body()
        .read_json()
        .with_context(|| format!("parsing the response of {url}"))?;
    Ok(release.tag_name)
}
