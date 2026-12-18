//! The one listing of the workspace tree: every file git tracks or would
//! track (untracked, not ignored: `.gitignore` is the one list of what is
//! not ours), and from it every `.rs` path, the `.rs` count of every
//! directory, the package directories, and the JavaScript glue below
//! `xtask/`. Lists only; reading is left to the model, which reads each
//! admitted file once.

use std::collections::BTreeMap;

use camino::{Utf8Path, Utf8PathBuf};

use crate::process;

/// Directories below `xtask/` whose JavaScript is test data, not glue.
const JS_SKIPPED_DIRS: &[&str] = &["tests", "fixtures", "snapshots"];

/// File extensions of JavaScript glue (and its templates).
const JS_EXTENSIONS: &[&str] = &["js", "mjs", "cjs", "ts", "tmpl"];

/// What the listing found; paths are relative to the root and sorted.
#[derive(Debug, Default)]
pub(crate) struct Tree {
    /// Every listed path, deleted ones included (git still tracks them).
    pub(crate) listed: Vec<Utf8PathBuf>,
    pub(crate) rust: Vec<Utf8PathBuf>,
    /// Every directory holding `.rs` files, with their count besides `mod.rs`.
    pub(crate) rust_dirs: Vec<(Utf8PathBuf, usize)>,
    pub(crate) js: Vec<Utf8PathBuf>,
    /// Every directory holding a `Cargo.toml` (a package or the workspace).
    pub(crate) packages: Vec<Utf8PathBuf>,
}

impl Tree {
    /// The tree of the git checkout at `root`.
    pub(crate) fn walk(root: &Utf8Path) -> anyhow::Result<Self> {
        let text = process::output(process::git(root).args([
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
        ]))?;
        let mut listed: Vec<Utf8PathBuf> = text
            .split('\0')
            .filter(|path| !path.is_empty())
            .map(Utf8PathBuf::from)
            .collect();
        listed.sort();
        listed.dedup();
        let mut tree = Self::default();
        let mut rs_counts: BTreeMap<Utf8PathBuf, usize> = BTreeMap::new();
        for path in listed.iter().filter(|path| root.join(path).is_file()) {
            let dir = path.parent().unwrap_or(Utf8Path::new("")).to_path_buf();
            match path.extension() {
                Some("rs") => {
                    let count = rs_counts.entry(dir).or_default();
                    if path.file_name() != Some("mod.rs") {
                        *count += 1;
                    }
                    tree.rust.push(path.clone());
                }
                Some(ext) if js_glue(path) && JS_EXTENSIONS.contains(&ext) => {
                    tree.js.push(path.clone());
                }
                _ if path.file_name() == Some("Cargo.toml") => tree.packages.push(dir),
                _ => {}
            }
        }
        tree.rust_dirs = rs_counts.into_iter().filter(|(_, n)| *n > 0).collect();
        tree.packages.sort();
        tree.listed = listed;
        Ok(tree)
    }
}

/// Whether `path` lies below `xtask/` outside its test-data directories.
fn js_glue(path: &Utf8Path) -> bool {
    let mut parts = path.components().map(|part| part.as_str());
    parts.next() == Some("xtask")
        && !path
            .parent()
            .into_iter()
            .flat_map(Utf8Path::components)
            .skip(1)
            .any(|part| JS_SKIPPED_DIRS.contains(&part.as_str()))
}

#[cfg(test)]
mod tests {
    use super::Tree;
    use crate::tidy::git_fixture::Repo;

    /// What git ignores is not ours: `.gitignore` is the one list, so an
    /// ignored scratch directory is never linted.
    #[test]
    fn the_tree_is_what_git_does_not_ignore() {
        let repo = Repo::new("main");
        repo.write(".gitignore", "scratch/\n");
        repo.write("Cargo.toml", "[workspace]\n");
        repo.write("src/a.rs", "");
        repo.write("src/mod.rs", "");
        repo.write("scratch/b.rs", "");
        repo.write("xtask/glue.mjs", "");
        repo.write("xtask/tests/data.mjs", "");
        repo.write("xtask/Cargo.toml", "");
        let tree = Tree::walk(repo.root()).unwrap();
        assert_eq!(tree.rust, ["src/a.rs", "src/mod.rs"]);
        assert_eq!(tree.rust_dirs, [("src".into(), 1)]);
        assert_eq!(tree.js, ["xtask/glue.mjs"]);
        assert_eq!(tree.packages, ["", "xtask"]);
    }
}
