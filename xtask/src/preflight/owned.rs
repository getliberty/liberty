//! The owned-paths gate: a branch may change only the paths listed in its
//! owned-paths file (`ready --owned <file>`), catching accidental edits to
//! unrelated files before merge.

use anyhow::Context as _;
use camino::Utf8Path;

use crate::process;
use crate::tidy::GitRev;

/// Path prefixes a branch may change: an exact file, or a directory ending
/// in `/`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OwnedPaths(Vec<String>);

impl OwnedPaths {
    pub fn new(paths: Vec<String>) -> Self {
        Self(paths)
    }

    /// The paths a task brief lists in `file`: one per line, relative to the
    /// workspace root; blank lines and `#` comments are skipped.
    pub fn load(file: &Utf8Path) -> anyhow::Result<Self> {
        let text = std::fs::read_to_string(file)
            .with_context(|| format!("reading the owned-paths file {file}"))?;
        let paths: Vec<String> = text
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty() && !line.starts_with('#'))
            .map(str::to_owned)
            .collect();
        anyhow::ensure!(
            !paths.is_empty(),
            "{file} names no owned path; list one path or directory (ending in `/`) per line"
        );
        Ok(Self(paths))
    }

    pub fn paths(&self) -> &[String] {
        &self.0
    }

    fn owns(&self, path: &str) -> bool {
        self.0.iter().any(|owned| {
            if owned.ends_with('/') {
                path.starts_with(owned.as_str())
            } else {
                path == owned
            }
        })
    }

    /// The lines of `changed` (one path each) these paths do not cover.
    pub fn outside<'a>(&self, changed: &'a str) -> Vec<&'a str> {
        changed
            .lines()
            .filter(|path| !path.is_empty() && !self.owns(path))
            .collect()
    }

    /// The files `HEAD` changes since its merge-base with `base` (both sides
    /// of a rename) that these paths do not cover.
    pub fn strays(&self, root: &Utf8Path, base: &GitRev) -> anyhow::Result<Vec<String>> {
        let range = format!("{base}...HEAD");
        let changed = process::output(process::git(root).args([
            "diff",
            "--name-only",
            "--no-renames",
            &range,
        ]))?;
        Ok(self
            .outside(&changed)
            .into_iter()
            .map(str::to_owned)
            .collect())
    }
}

/// `ready --owned <file>`: fails when the branch changes a path the task
/// brief's owned-paths `file` does not list.
pub fn check_owned_file(root: &Utf8Path, base: &GitRev, file: &Utf8Path) -> anyhow::Result<()> {
    let owned = OwnedPaths::load(file)?;
    let strays = owned.strays(root, base)?;
    anyhow::ensure!(
        strays.is_empty(),
        "the task ({file}) owns only [{}], but this branch also changes:\n{}\n\
         Revert those files, or ask the coordinator to extend the task's owned paths.",
        owned.paths().join(", "),
        strays.join("\n")
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use camino::Utf8PathBuf;

    use super::{OwnedPaths, check_owned_file};
    use crate::tidy::git_fixture::Repo;

    #[test]
    fn exact_files_and_directory_prefixes_are_owned() {
        let owned = OwnedPaths::new(vec!["crates/a/".to_owned(), "docs/x.md".to_owned()]);
        let changed = "crates/a/src/lib.rs\ndocs/x.md\ncrates/ab/lib.rs\ndocs/x.md.bak\n";
        assert_eq!(
            owned.outside(changed),
            ["crates/ab/lib.rs", "docs/x.md.bak"]
        );
    }

    #[test]
    fn a_task_that_strays_into_a_shared_file_fails_naming_it() {
        let repo = Repo::new("m1");
        repo.write("crates/a/src/lib.rs", "a");
        repo.write("crates/core/src/limits/budgets.rs", "b");
        repo.commit();
        repo.git(&["switch", "-q", "-c", "task"]);
        let dir = tempfile::tempdir().unwrap();
        let file = Utf8PathBuf::from_path_buf(dir.path().join("owned.txt")).unwrap();
        std::fs::write(&file, "# task T1\ncrates/a/\n\n").unwrap();
        repo.write("crates/a/src/lib.rs", "changed");
        repo.commit();
        check_owned_file(repo.root(), &"m1".parse().unwrap(), &file).unwrap();

        repo.write("crates/core/src/limits/budgets.rs", "changed");
        repo.commit();
        let error = check_owned_file(repo.root(), &"m1".parse().unwrap(), &file)
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("crates/core/src/limits/budgets.rs"),
            "{error}"
        );
    }

    #[test]
    fn an_empty_owned_file_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let file = Utf8PathBuf::from_path_buf(dir.path().join("owned.txt")).unwrap();
        std::fs::write(&file, "# nothing\n").unwrap();
        assert!(OwnedPaths::load(&file).is_err());
    }
}
