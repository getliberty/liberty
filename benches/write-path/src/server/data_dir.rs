//! The native cluster's data directory, validated: `bench.toml [native]
//! data_dir` must be a plain relative path under the workspace's `target/`
//! and must still be there once symlinks are resolved, so `server down`
//! can never remove anything else. The harness marks a directory it
//! created and removes only a marked one.

use std::io;
use std::path::{Component, Path, PathBuf};

/// Written into the data directory by `server up`.
const MARKER: &str = "LIBERTY_WRITE_PATH_BENCH_CLUSTER";

/// Why a configured `data_dir` is refused.
#[derive(Debug, thiserror::Error)]
pub(crate) enum DataDirError {
    #[error(
        "bench.toml [native] data_dir {0:?} is absolute: give a path under target/, relative to the workspace root"
    )]
    Absolute(String),
    #[error(
        "bench.toml [native] data_dir {0:?} has a `..` or `.` component: give a plain path under target/"
    )]
    NotPlain(String),
    #[error("bench.toml [native] data_dir {0:?} is not inside target/ (e.g. target/write-path-pg)")]
    OutsideTarget(String),
    #[error(
        "bench.toml [native] data_dir {configured:?} resolves to {} outside {} (a symlink escapes target/)",
        resolved.display(),
        target.display()
    )]
    Escapes {
        configured: String,
        resolved: PathBuf,
        target: PathBuf,
    },
    #[error("resolving bench.toml [native] data_dir at {}: {source}", path.display())]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error(
        "refusing to remove {}: it has no {MARKER} file, so the bench did not create it",
        .0.display()
    )]
    Unmarked(PathBuf),
}

/// A validated data directory (absolute, symlinks resolved, under target/).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DataDir(PathBuf);

fn io_error(path: &Path) -> impl FnOnce(io::Error) -> DataDirError + '_ {
    move |source| DataDirError::Io {
        path: path.to_path_buf(),
        source,
    }
}

impl DataDir {
    /// Resolves `configured` against the workspace `root`.
    pub(crate) fn resolve(root: &Path, configured: &str) -> Result<Self, DataDirError> {
        let relative = Path::new(configured);
        if relative.is_absolute() {
            return Err(DataDirError::Absolute(configured.to_owned()));
        }
        let mut parts = Vec::new();
        for component in relative.components() {
            match component {
                Component::Normal(part) => parts.push(part.to_owned()),
                _ => return Err(DataDirError::NotPlain(configured.to_owned())),
            }
        }
        if parts.len() < 2 || parts[0] != "target" {
            return Err(DataDirError::OutsideTarget(configured.to_owned()));
        }
        let target = root.join("target");
        std::fs::create_dir_all(&target).map_err(io_error(&target))?;
        let target = target.canonicalize().map_err(io_error(&target))?;
        // Canonicalise the deepest part that exists (a symlink counts as
        // existing, even dangling: then canonicalising it fails), then add
        // the parts still to be created.
        let mut existing = root.join(relative);
        let mut missing = Vec::new();
        while std::fs::symlink_metadata(&existing).is_err() {
            if let Some(name) = existing.file_name() {
                missing.push(name.to_owned());
            }
            if !existing.pop() {
                break;
            }
        }
        let mut resolved = existing.canonicalize().map_err(io_error(&existing))?;
        resolved.extend(missing.iter().rev());
        if !resolved.starts_with(&target) || resolved == target {
            return Err(DataDirError::Escapes {
                configured: configured.to_owned(),
                resolved,
                target,
            });
        }
        Ok(Self(resolved))
    }

    pub(crate) fn path(&self) -> &Path {
        &self.0
    }

    /// Marks a directory `server up` created.
    pub(crate) fn mark(&self) -> Result<(), DataDirError> {
        let marker = self.0.join(MARKER);
        std::fs::write(
            &marker,
            "created by `write-path --server native server up`\n",
        )
        .map_err(io_error(&marker))
    }

    /// `Unmarked` unless the directory carries the bench's marker.
    pub(crate) fn require_marked(&self) -> Result<(), DataDirError> {
        if self.0.join(MARKER).is_file() {
            Ok(())
        } else {
            Err(DataDirError::Unmarked(self.0.clone()))
        }
    }

    /// Removes the directory when it is marked; `Unmarked` otherwise.
    /// A missing directory is already removed.
    pub(crate) fn remove(&self) -> Result<(), DataDirError> {
        if std::fs::symlink_metadata(&self.0).is_err() {
            return Ok(());
        }
        self.require_marked()?;
        std::fs::remove_dir_all(&self.0).map_err(io_error(&self.0))
    }
}

#[cfg(test)]
mod tests {
    use super::{DataDir, DataDirError};

    #[test]
    fn only_plain_paths_under_target_are_accepted() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let ok = DataDir::resolve(root.path(), "target/write-path-pg")?;
        assert!(
            ok.path()
                .starts_with(root.path().canonicalize()?.join("target"))
        );
        for (bad, what) in [
            ("/var/lib/postgresql", "absolute"),
            ("target/../src", "dot-dot"),
            ("./target/pg", "dot"),
            ("target", "target itself"),
            ("build/pg", "outside target"),
        ] {
            let refused = DataDir::resolve(root.path(), bad);
            assert!(
                matches!(
                    refused,
                    Err(DataDirError::Absolute(_)
                        | DataDirError::NotPlain(_)
                        | DataDirError::OutsideTarget(_))
                ),
                "{what}: {refused:?}"
            );
        }
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_out_of_target_is_refused() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let elsewhere = tempfile::tempdir()?;
        std::fs::create_dir_all(root.path().join("target"))?;
        std::os::unix::fs::symlink(elsewhere.path(), root.path().join("target/escape"))?;
        let refused = DataDir::resolve(root.path(), "target/escape/pg");
        assert!(
            matches!(refused, Err(DataDirError::Escapes { .. })),
            "{refused:?}"
        );
        Ok(())
    }

    #[test]
    fn remove_takes_only_a_marked_directory() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let dir = DataDir::resolve(root.path(), "target/pg")?;
        dir.remove()?; // missing: nothing to do
        std::fs::create_dir_all(dir.path())?;
        std::fs::write(dir.path().join("PG_VERSION"), "18")?;
        assert!(matches!(dir.remove(), Err(DataDirError::Unmarked(_))));
        assert!(
            dir.path().join("PG_VERSION").exists(),
            "an unmarked directory stays"
        );
        dir.mark()?;
        dir.remove()?;
        assert!(!dir.path().exists());
        Ok(())
    }
}
