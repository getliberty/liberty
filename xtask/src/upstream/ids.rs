//! The typed strings of the upstream layer, each validated once where it is
//! parsed: a full commit id, a sha256 digest, and a file name that is safe
//! to join below a checkout directory.

use std::fmt;

use serde::{Deserialize, Deserializer};

/// `n` lowercase hex digits.
fn is_lower_hex(text: &str, n: usize) -> bool {
    text.len() == n && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// A full git commit id: 40 lowercase hex digits. A commit pins content by
/// hash, so a fetch at it needs no separate checksum. Never starts with `-`,
/// so it is never read as a git option.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct CommitId(String);

impl CommitId {
    pub fn parse(text: &str) -> anyhow::Result<Self> {
        anyhow::ensure!(
            Self::is_commit_id(text),
            "`{text}` is not a full commit id (40 lowercase hex digits)"
        );
        Ok(Self(text.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub(super) fn is_commit_id(text: &str) -> bool {
        is_lower_hex(text, 40)
    }
}

impl fmt::Display for CommitId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A sha256 digest: 64 lowercase hex digits.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sha256(String);

impl Sha256 {
    pub fn parse(text: &str) -> anyhow::Result<Self> {
        anyhow::ensure!(
            is_lower_hex(text, 64),
            "`{text}` is not a sha256 digest (64 lowercase hex digits)"
        );
        Ok(Self(text.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Sha256 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for Sha256 {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Self::parse(&text).map_err(serde::de::Error::custom)
    }
}

/// One path component from upstream data (a release asset's name, a
/// dataset id): not empty, no `/` or `\`, not `.` or `..`, no NUL. Joined
/// below a directory, it stays in that directory.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct FileName(String);

impl FileName {
    pub fn parse(text: &str) -> anyhow::Result<Self> {
        anyhow::ensure!(
            !text.is_empty() && text != "." && text != ".." && !text.contains(['/', '\\', '\0']),
            "`{text}` is not a plain file name (it is empty, `.`, `..`, or holds a path separator)"
        );
        Ok(Self(text.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for FileName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for FileName {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Self::parse(&text).map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::{CommitId, FileName, Sha256};

    #[test]
    fn digests_and_commit_ids_are_full_lowercase_hex() {
        let sha = "895b10".repeat(10) + "abcd";
        assert!(Sha256::parse(&sha).is_ok());
        for bad in [
            "ab",
            "",
            &sha.to_uppercase(),
            &format!("{sha}0"),
            &sha.replace('a', "g"),
        ] {
            assert!(Sha256::parse(bad).is_err(), "{bad}");
        }
        assert!(CommitId::parse(&"a".repeat(40)).is_ok());
        assert!(CommitId::parse("HEAD~1").is_err());
    }

    #[test]
    fn a_file_name_cannot_leave_its_directory() {
        assert!(FileName::parse("suite.ndjson").is_ok());
        assert!(FileName::parse("dataset-1").is_ok());
        for bad in ["", ".", "..", "../x", "a/b", "/etc/passwd", "a\\b", "a\0b"] {
            assert!(FileName::parse(bad).is_err(), "{bad:?}");
        }
    }
}
