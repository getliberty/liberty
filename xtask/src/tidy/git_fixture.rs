//! Throwaway git repositories for the base-revision tests.

use camino::Utf8Path;
use tempfile::TempDir;

use super::merge_base::git;

pub(crate) struct Repo {
    dir: TempDir,
}

impl Repo {
    /// An empty repository whose first branch is `branch`.
    pub(crate) fn new(branch: &str) -> Self {
        let repo = Self {
            dir: TempDir::new().unwrap(),
        };
        repo.git(&["init", "-q", "-b", branch]);
        repo
    }

    pub(crate) fn root(&self) -> &Utf8Path {
        Utf8Path::from_path(self.dir.path()).unwrap()
    }

    pub(crate) fn write(&self, path: &str, text: &str) {
        let path = self.root().join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    /// Commits everything and returns the new commit's sha.
    pub(crate) fn commit(&self) -> String {
        self.commit_with("test")
    }

    /// Commits everything with `message` and returns the new commit's sha.
    pub(crate) fn commit_with(&self, message: &str) -> String {
        self.git(&["add", "-A"]);
        crate::process::output(self.command().args(["commit", "-q", "-m", message])).unwrap();
        self.git(&["rev-parse", "HEAD"]).trim().to_owned()
    }

    /// `git` in this repository with a fixed identity and no hooks or
    /// signing, for commands that may fail or that commit (`merge`).
    pub(crate) fn command(&self) -> std::process::Command {
        let mut command = crate::process::git(self.root());
        command.args([
            "-c",
            "user.name=tidy",
            "-c",
            "user.email=tidy@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.hooksPath=/dev/null",
        ]);
        command
    }

    pub(crate) fn git(&self, args: &[&str]) -> String {
        git(self.root(), args).unwrap()
    }
}
