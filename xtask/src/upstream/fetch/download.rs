//! Bounded downloads, checksums and writing what was downloaded.

use anyhow::{Context as _, bail};
use camino::Utf8Path;
use sha2::{Digest as _, Sha256};

/// Upper bound for a single download.
const MAX_DOWNLOAD_BYTES: u64 = 1024 * 1024 * 1024;

/// Reads a `file://<absolute path>` URL from disk, anything else over HTTP.
pub fn download(url: &str) -> anyhow::Result<Vec<u8>> {
    if let Some(path) = url.strip_prefix("file://") {
        return std::fs::read(path).with_context(|| format!("reading {path}"));
    }
    ureq::get(url)
        .call()
        .with_context(|| format!("downloading {url}"))?
        .into_body()
        .with_config()
        .limit(MAX_DOWNLOAD_BYTES)
        .read_to_vec()
        .with_context(|| format!("reading the body of {url}"))
}

/// Fails unless the sha256 of `bytes` equals `expected` (hex).
pub fn verify_sha256(bytes: &[u8], expected: &str) -> anyhow::Result<()> {
    let actual = sha256_hex(bytes);
    if actual.eq_ignore_ascii_case(expected) {
        Ok(())
    } else {
        bail!("checksum mismatch: pinned sha256 {expected}, downloaded {actual}")
    }
}

/// Lowercase hex sha256 of `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// Writes `bytes` to `path`, creating its directory.
pub fn write_file(path: &Utf8Path, bytes: &[u8]) -> anyhow::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).with_context(|| format!("creating {parent}"))?;
    }
    std::fs::write(path, bytes).with_context(|| format!("writing {path}"))
}

#[cfg(test)]
mod tests {
    use super::{sha256_hex, verify_sha256};

    #[test]
    fn checksums_are_verified() {
        let digest = sha256_hex(b"abc");
        assert!(verify_sha256(b"abc", &digest).is_ok());
        assert!(verify_sha256(b"abc", &digest.to_uppercase()).is_ok());
        let error = verify_sha256(b"abd", &digest).expect_err("mismatch");
        assert!(error.to_string().contains("checksum mismatch"), "{error}");
    }
}
