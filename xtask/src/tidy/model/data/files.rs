//! The workspace's data files (lists, the lock, the fact registry, configs)
//! as the rules read them: each file read from the working tree at most once
//! per run and shared, so a rule never opens a file itself.

use std::cell::RefCell;
use std::collections::HashMap;
use std::io::ErrorKind;
use std::rc::Rc;

use anyhow::Context as _;
use camino::{Utf8Path, Utf8PathBuf};

/// One entry of a listed directory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Entry {
    pub(crate) name: String,
    /// A directory (a symlink to one included).
    pub(crate) is_dir: bool,
}

/// The working tree's data files, read on first use.
pub(crate) struct Files {
    root: Utf8PathBuf,
    texts: RefCell<HashMap<Utf8PathBuf, Option<Rc<str>>>>,
}

impl Files {
    pub(crate) fn new(root: &Utf8Path) -> Self {
        Self {
            root: root.to_path_buf(),
            texts: RefCell::default(),
        }
    }

    /// The text of the file at `path` (relative to the root); `None` only
    /// when there is no such file.
    pub(crate) fn text(&self, path: &Utf8Path) -> anyhow::Result<Option<Rc<str>>> {
        if let Some(text) = self.texts.borrow().get(path) {
            return Ok(text.clone());
        }
        let full = self.root.join(path);
        let text = match std::fs::read_to_string(&full) {
            Ok(text) => Some(Rc::from(text)),
            Err(e) if e.kind() == ErrorKind::NotFound => None,
            Err(e) => return Err(e).with_context(|| format!("reading {full}")),
        };
        self.texts
            .borrow_mut()
            .insert(path.to_path_buf(), text.clone());
        Ok(text)
    }

    /// The text of the file at `path`, which must exist.
    pub(crate) fn required(&self, path: &Utf8Path) -> anyhow::Result<Rc<str>> {
        self.text(path)?
            .with_context(|| format!("reading {}: no such file", self.root.join(path)))
    }

    /// The entries of the directory `dir` (relative to the root), sorted; a
    /// missing directory has none.
    pub(crate) fn entries(&self, dir: &Utf8Path) -> anyhow::Result<Vec<Entry>> {
        let full = self.root.join(dir);
        let listing = match full.read_dir_utf8() {
            Ok(listing) => listing,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e).with_context(|| format!("listing {full}")),
        };
        let mut entries = Vec::new();
        for entry in listing {
            let entry = entry.with_context(|| format!("listing {full}"))?;
            entries.push(Entry {
                name: entry.file_name().to_owned(),
                // Follows symlinks: a linked `vendor/` is a directory.
                is_dir: entry.path().is_dir(),
            });
        }
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(entries)
    }
}

#[cfg(test)]
mod tests {
    use camino::Utf8Path;
    use tempfile::TempDir;

    use super::{Entry, Files};

    #[test]
    fn reads_each_file_once_and_tells_missing_from_unreadable() {
        let dir = TempDir::new().unwrap();
        let root = Utf8Path::from_path(dir.path()).unwrap();
        std::fs::write(root.join("a.toml"), "x").unwrap();
        std::fs::create_dir(root.join("d")).unwrap();
        let files = Files::new(root);
        assert_eq!(files.text("a.toml".into()).unwrap().as_deref(), Some("x"));
        std::fs::write(root.join("a.toml"), "changed").unwrap();
        assert_eq!(files.text("a.toml".into()).unwrap().as_deref(), Some("x"));
        assert_eq!(files.text("b.toml".into()).unwrap(), None);
        assert!(files.required("b.toml".into()).is_err());
        assert!(files.text("d".into()).is_err(), "a directory is no file");
        assert_eq!(files.entries("missing".into()).unwrap(), []);
        assert_eq!(
            files.entries("".into()).unwrap(),
            [
                Entry {
                    name: "a.toml".into(),
                    is_dir: false
                },
                Entry {
                    name: "d".into(),
                    is_dir: true
                }
            ]
        );
    }
}
