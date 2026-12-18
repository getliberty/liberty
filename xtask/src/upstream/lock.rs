//! `conformance/upstream.toml`: the pinned revision of every upstream suite,
//! how to fetch it, and the GROQ version a GROQ suite is judged against.

use std::collections::BTreeMap;
use std::fmt;

use anyhow::Context as _;
use camino::{Utf8Path, Utf8PathBuf};
use serde::{Deserialize, Deserializer};

use super::ids::{CommitId, FileName, Sha256};

/// A pinned revision: a release tag, or a full commit id (anything that reads
/// as 40 lowercase hex digits).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Revision {
    Tag(String),
    Commit(CommitId),
}

impl Revision {
    pub fn parse(text: &str) -> anyhow::Result<Self> {
        anyhow::ensure!(
            !text.is_empty() && !text.contains(['/', '\\']) && text != "." && text != "..",
            "`{text}` is not a revision (it names the checkout directory)"
        );
        Ok(if CommitId::is_commit_id(text) {
            Self::Commit(CommitId::parse(text)?)
        } else {
            Self::Tag(text.to_owned())
        })
    }

    pub fn as_str(&self) -> &str {
        match self {
            Self::Tag(tag) => tag,
            Self::Commit(commit) => commit.as_str(),
        }
    }
}

impl fmt::Display for Revision {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for Revision {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Self::parse(&text).map_err(serde::de::Error::custom)
    }
}

/// How a pinned revision is fetched; the generic fetchers in
/// [`super::fetch`] implement each kind once.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub enum Fetch {
    /// One asset of the GitHub release tagged `rev`, verified against
    /// `sha256` (recorded by `cargo xtask upstream bump`; there is no
    /// trust on first use, so a pin without it does not parse).
    GithubReleaseAsset { name: FileName, sha256: Sha256 },
    /// A shallow git checkout of `rev`, which must be a full commit id.
    GitRev,
}

/// One pinned upstream suite.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pin {
    /// GitHub `owner/name`.
    pub repo: String,
    pub rev: Revision,
    pub source: Fetch,
    /// The GROQ version a GROQ suite's cases are judged against: a case
    /// whose declared version requirement it does not meet does not apply.
    #[serde(default, deserialize_with = "groq_version")]
    pub groq_version: Option<semver::Version>,
}

fn groq_version<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<semver::Version>, D::Error> {
    let text = String::deserialize(deserializer)?;
    semver::Version::parse(&text)
        .map(Some)
        .map_err(|error| serde::de::Error::custom(format!("groq_version `{text}`: {error}")))
}

/// The parsed lock, keyed by suite id.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SuiteLock {
    pub suites: BTreeMap<String, Pin>,
}

impl SuiteLock {
    /// Location of the lock relative to the workspace root.
    pub const PATH: &str = "conformance/upstream.toml";

    /// Reads and validates the lock of the workspace at `root`.
    pub fn load(root: &Utf8Path) -> anyhow::Result<Self> {
        let path = root.join(Self::PATH);
        let text = std::fs::read_to_string(&path).with_context(|| format!("reading {path}"))?;
        Self::parse(&text).with_context(|| format!("parsing {path}"))
    }

    /// Parses and validates a lock: a `git-rev` pin must name a full commit.
    pub fn parse(text: &str) -> anyhow::Result<Self> {
        let lock: Self = toml::from_str(text)?;
        for (id, pin) in &lock.suites {
            if pin.source == Fetch::GitRev {
                anyhow::ensure!(
                    matches!(pin.rev, Revision::Commit(_)),
                    "`{id}` is fetched as a `git-rev`, so its rev `{}` must be a full commit id",
                    pin.rev
                );
            }
        }
        Ok(lock)
    }

    /// The pin of suite `id`.
    pub fn pin(&self, id: &str) -> anyhow::Result<&Pin> {
        self.suites
            .get(id)
            .with_context(|| format!("`{id}` is not pinned in {}", Self::PATH))
    }

    /// Fails unless the lock pins exactly the suites `registered`.
    pub fn check_registered(&self, registered: &[&str]) -> anyhow::Result<()> {
        let pinned: Vec<&str> = self.suites.keys().map(String::as_str).collect();
        let mut expected = registered.to_vec();
        expected.sort_unstable();
        anyhow::ensure!(
            pinned == expected,
            "{} pins [{}], but the registered suites (`suites::ALL`) are [{}]",
            Self::PATH,
            pinned.join(", "),
            expected.join(", ")
        );
        Ok(())
    }
}

/// Where revision `rev` of suite `id` is fetched to.
pub fn checkout_dir(vendor_dir: &Utf8Path, id: &str, rev: &Revision) -> Utf8PathBuf {
    vendor_dir.join(id).join(rev.as_str())
}

#[cfg(test)]
mod tests {
    use super::{CommitId, Fetch, Revision, SuiteLock};
    use crate::workspace;

    const ASSET: &str = "[suites.a]\nrepo = \"o/a\"\nrev = \"v1.0.0\"\nsource = { kind = \"github-release-asset\", name = \"s.ndjson\", sha256 = \"e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855\" }\ngroq_version = \"1.2.0\"\n";
    const SHA: &str = "bfcd78886fa8fe51f15c980a8d0d9e536b993eb9";

    #[test]
    fn the_workspace_lock_parses() {
        let root = workspace::root().expect("workspace root");
        let lock = SuiteLock::load(&root).expect("upstream.toml parses");
        let groq = lock.pin("groq-suite").expect("groq-suite is pinned");
        assert!(groq.groq_version.is_some());
        assert!(matches!(groq.source, Fetch::GithubReleaseAsset { .. }));
    }

    #[test]
    fn revisions_are_typed() {
        assert_eq!(
            Revision::parse(SHA).expect("commit"),
            Revision::Commit(CommitId::parse(SHA).expect("commit id"))
        );
        assert_eq!(
            Revision::parse("v1.0.5").expect("tag"),
            Revision::Tag("v1.0.5".into())
        );
        for bad in ["", "..", "a/b"] {
            assert!(Revision::parse(bad).is_err(), "{bad}");
        }
        assert!(CommitId::parse(&SHA.to_uppercase()).is_err());
    }

    #[test]
    fn a_release_asset_needs_its_checksum() {
        let lock = SuiteLock::parse(ASSET).expect("parses");
        assert_eq!(
            lock.pin("a").expect("pinned").groq_version,
            Some(semver::Version::new(1, 2, 0))
        );
        let without = ASSET.replace(
            ", sha256 = \"e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855\"",
            "",
        );
        let error = SuiteLock::parse(&without).expect_err("no checksum");
        assert!(format!("{error:#}").contains("sha256"), "{error:#}");
        let short = ASSET.replace(
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
            "ab",
        );
        let error = SuiteLock::parse(&short).expect_err("not a digest");
        assert!(
            format!("{error:#}").contains("64 lowercase hex"),
            "{error:#}"
        );
        let escaping = ASSET.replace("s.ndjson", "../s.ndjson");
        let error = SuiteLock::parse(&escaping).expect_err("not a file name");
        assert!(
            format!("{error:#}").contains("plain file name"),
            "{error:#}"
        );
    }

    #[test]
    fn a_git_rev_pin_needs_a_commit_id() {
        let git = |rev: &str| {
            format!(
                "[suites.b]\nrepo = \"o/b\"\nrev = \"{rev}\"\nsource = {{ kind = \"git-rev\" }}\n"
            )
        };
        assert!(SuiteLock::parse(&git(SHA)).is_ok());
        let error = SuiteLock::parse(&git("main")).expect_err("a branch is no pin");
        assert!(error.to_string().contains("full commit id"), "{error}");
    }

    #[test]
    fn malformed_groq_version_and_unknown_keys_are_errors() {
        assert!(SuiteLock::parse(&ASSET.replace("1.2.0", "1.2")).is_err());
        assert!(SuiteLock::parse(&format!("{ASSET}bump = true\n")).is_err());
    }

    #[test]
    fn the_lock_must_pin_exactly_the_registered_suites() {
        let lock = SuiteLock::parse(ASSET).expect("parses");
        assert!(lock.check_registered(&["a"]).is_ok());
        assert!(lock.check_registered(&["a", "b"]).is_err());
        assert!(lock.check_registered(&[]).is_err());
    }
}
