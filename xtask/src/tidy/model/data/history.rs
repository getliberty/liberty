//! Git history as the rules read it: a file at a revision (cached per run)
//! and the history queries of the monotonic rules, all run through
//! [`crate::process`], so a rule never spawns `git` itself.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use anyhow::Context as _;
use camino::{Utf8Path, Utf8PathBuf};

use crate::tidy::merge_base::git;

/// A file's text at a revision, `None` when the revision has no such file.
type Text = Option<Rc<str>>;

/// The repository at the workspace root.
pub(crate) struct History {
    root: Utf8PathBuf,
    /// `(revision, path)` to the file's text there.
    files: RefCell<HashMap<(String, String), Text>>,
}

impl History {
    pub(crate) fn new(root: &Utf8Path) -> Self {
        Self {
            root: root.to_path_buf(),
            files: RefCell::default(),
        }
    }

    /// The text of `path` at revision `rev`; `None` only when the revision
    /// has no such file. Any other git failure is an error.
    pub(crate) fn file_at(&self, rev: &str, path: &str) -> anyhow::Result<Text> {
        let key = (rev.to_owned(), path.to_owned());
        if let Some(text) = self.files.borrow().get(&key) {
            return Ok(text.clone());
        }
        let listed = self.git(&["ls-tree", "--name-only", rev, "--", path])?;
        let text = if listed.trim().is_empty() {
            None
        } else {
            Some(Rc::from(self.git(&["show", &format!("{rev}:{path}")])?))
        };
        self.files.borrow_mut().insert(key, text.clone());
        Ok(text)
    }

    /// The working-tree text of every file under `dir` that was added or
    /// changed since `rev`, or is not yet tracked: what this change says
    /// there (deleted files have no text and are left out).
    pub(crate) fn changed_texts(&self, rev: &str, dir: &str) -> anyhow::Result<Vec<String>> {
        let changed = self.git(&["diff", "--name-only", "--diff-filter=d", rev, "--", dir])?;
        let untracked = self.git(&["ls-files", "--others", "--exclude-standard", "--", dir])?;
        changed
            .lines()
            .chain(untracked.lines())
            .filter(|path| !path.is_empty())
            .map(|path| {
                let path = self.root.join(path);
                std::fs::read_to_string(&path).with_context(|| format!("reading {path}"))
            })
            .collect()
    }

    /// The files under `dir` added since `rev` (committed or staged;
    /// untracked files are not counted), relative to the root.
    pub(crate) fn added_files(&self, rev: &str, dir: &str) -> anyhow::Result<Vec<String>> {
        let added = self.git(&["diff", "--name-only", "--diff-filter=A", rev, "--", dir])?;
        Ok(added.lines().map(str::to_owned).collect())
    }

    /// Runs `git args` at the root and returns its stdout.
    pub(crate) fn git(&self, args: &[&str]) -> anyhow::Result<String> {
        git(&self.root, args)
    }
}

#[cfg(test)]
mod tests {
    use super::History;
    use crate::tidy::git_fixture::Repo;

    #[test]
    fn file_at_is_none_only_for_a_missing_path() {
        let repo = Repo::new("main");
        repo.write("a.txt", "1");
        let base = repo.commit();
        let history = History::new(repo.root());
        assert_eq!(
            history.file_at(&base, "a.txt").unwrap().as_deref(),
            Some("1")
        );
        assert_eq!(history.file_at(&base, "b.txt").unwrap(), None);
        assert!(history.file_at("no-such-rev", "a.txt").is_err());
    }
}
