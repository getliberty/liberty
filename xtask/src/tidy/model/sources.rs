//! [`Model`]: the workspace as tidy's rules see it. Built once per run: one
//! tree walk, each admitted source file read once, each `.rs` file lexed and parsed
//! once ([`RustFile`]). `--file`/`--changed` narrow what is read through the
//! [`Filter`]; the rules are the same either way.

use std::cell::OnceCell;
use std::io::ErrorKind;

use anyhow::Context as _;
use camino::{Utf8Path, Utf8PathBuf};
use cargo_metadata::Metadata;

use super::data::{Checkout, Duplicate, Files, History, Lists, Lock};
use super::data::{checkouts, clones};
use super::filter::Filter;
use super::rust::RustFile;
use super::walk::Tree;
use crate::tidy::Scope;
use crate::workspace;

/// A non-Rust text file.
#[derive(Debug)]
pub(crate) struct TextFile {
    pub(crate) path: Utf8PathBuf,
    pub(crate) text: String,
}

/// A tracked (or untracked, not ignored) file of the workspace.
#[derive(Clone, Copy)]
pub(crate) enum Tracked<'a> {
    Rust(&'a RustFile),
    Text(&'a TextFile),
}

/// The workspace: what the walk found, the admitted files, and (loaded on
/// first use) the tracked files, the cargo metadata, the data files and the
/// git history.
pub(crate) struct Model {
    pub(crate) root: Utf8PathBuf,
    pub(crate) scope: Scope,
    /// The revision the monotonic rules compare against.
    pub(crate) base: String,
    pub(crate) filter: Filter,
    /// Every directory holding `.rs` files and their count (unfiltered).
    pub(crate) rust_dirs: Vec<(Utf8PathBuf, usize)>,
    /// Every directory holding a `Cargo.toml`, sorted (unfiltered).
    pub(crate) packages: Vec<Utf8PathBuf>,
    /// The admitted `.rs` files, sorted by path.
    pub(crate) rust: Vec<RustFile>,
    /// The admitted JavaScript glue below `xtask/`.
    pub(crate) js: Vec<TextFile>,
    /// `cargo metadata` and the manifests, loaded on first use.
    cargo: OnceCell<Cargo>,
    /// The admitted tracked non-Rust text files, read on first use.
    texts: OnceCell<Vec<TextFile>>,
    /// The admitted tracked paths (git's listing, deleted ones included).
    tracked: Vec<Utf8PathBuf>,
    /// The suite checkouts and their cases, discovered on first use.
    checkouts: OnceCell<Vec<Checkout>>,
    /// The code's clones (one jscpd run), found on first use.
    duplicates: OnceCell<Vec<Duplicate>>,
    /// The working tree's data files, each read on first use.
    pub(crate) files: Files,
    /// Files at other revisions and history queries.
    pub(crate) history: History,
    /// The expectations lists, now and at the base, read on first use.
    pub(super) lists: OnceCell<Lists>,
    /// The upstream lock, read on first use.
    pub(super) lock: OnceCell<Lock>,
}

/// A [`RustFile`] the model holds, or one read for the caller.
pub(crate) enum Parsed<'a> {
    Loaded(&'a RustFile),
    Read(Box<RustFile>),
}

impl std::ops::Deref for Parsed<'_> {
    type Target = RustFile;

    fn deref(&self) -> &RustFile {
        match self {
            Self::Loaded(file) => file,
            Self::Read(file) => file,
        }
    }
}

/// `cargo metadata` and every member's parsed manifest.
pub(crate) struct Cargo {
    pub(crate) metadata: Metadata,
    pub(crate) manifests: Vec<(Utf8PathBuf, toml::Table)>,
}

impl Model {
    /// Walks `root`, reads and parses every `.rs` file `filter` admits.
    pub(crate) fn load(
        root: &Utf8Path,
        scope: Scope,
        base: String,
        filter: Filter,
    ) -> anyhow::Result<Self> {
        let tree = Tree::walk(root)?;
        let rust = tree
            .rust
            .into_iter()
            .filter(|path| filter.admits(path))
            .map(|path| read_rust(root, path))
            .collect::<anyhow::Result<Vec<_>>>()?;
        let js = tree
            .js
            .into_iter()
            .filter(|path| filter.admits(path))
            .map(|path| read_text(root, path))
            .collect::<anyhow::Result<Vec<_>>>()?;
        let tracked = tree
            .listed
            .into_iter()
            .filter(|path| filter.admits(path))
            .collect();
        Ok(Self {
            tracked,
            root: root.to_path_buf(),
            scope,
            base,
            filter,
            rust_dirs: tree.rust_dirs,
            packages: tree.packages,
            rust,
            js,
            cargo: OnceCell::new(),
            texts: OnceCell::new(),
            checkouts: OnceCell::new(),
            duplicates: OnceCell::new(),
            files: Files::new(root),
            history: History::new(root),
            lists: OnceCell::new(),
            lock: OnceCell::new(),
        })
    }

    /// The admitted product files ([`RustFile::is_product`]): what the
    /// rules about shipped behaviour judge.
    pub(crate) fn product_files(&self) -> impl Iterator<Item = &RustFile> {
        self.rust.iter().filter(|file| file.is_product())
    }

    /// The admitted product and tooling files ([`RustFile::is_code`]).
    pub(crate) fn code_files(&self) -> impl Iterator<Item = &RustFile> {
        self.rust.iter().filter(|file| file.is_code())
    }

    /// `cargo metadata` and the member manifests (run on first use).
    pub(crate) fn cargo(&self) -> anyhow::Result<&Cargo> {
        if let Some(cargo) = self.cargo.get() {
            return Ok(cargo);
        }
        let cargo = Cargo::load(&self.root)?;
        Ok(self.cargo.get_or_init(|| cargo))
    }

    /// The upstream suite checkouts and their pinned cases (discovered on
    /// first use).
    pub(crate) fn checkouts(&self) -> anyhow::Result<&[Checkout]> {
        if let Some(checkouts) = self.checkouts.get() {
            return Ok(checkouts);
        }
        let checkouts = checkouts::discover(&self.root)?;
        Ok(self.checkouts.get_or_init(|| checkouts))
    }

    /// The clones in the workspace's code, unfiltered (found on first use):
    /// a new copy of an untouched file is still found by a narrowed run.
    pub(crate) fn duplicates(&self) -> anyhow::Result<&[Duplicate]> {
        if let Some(duplicates) = self.duplicates.get() {
            return Ok(duplicates);
        }
        let duplicates = clones::find(&self.root)?;
        Ok(self.duplicates.get_or_init(|| duplicates))
    }

    /// The admitted `.rs` file at `path`, if any.
    pub(crate) fn rust_file(&self, path: &Utf8Path) -> Option<&RustFile> {
        self.rust
            .binary_search_by(|file| file.path.as_path().cmp(path))
            .ok()
            .map(|at| &self.rust[at])
    }

    /// The `.rs` file at `path`: the admitted one, or (outside the filter)
    /// read and parsed now, for a rule that needs one file as context.
    pub(crate) fn rust_file_or_parse(&self, path: &Utf8Path) -> anyhow::Result<Parsed<'_>> {
        match self.rust_file(path) {
            Some(file) => Ok(Parsed::Loaded(file)),
            None => Ok(Parsed::Read(Box::new(read_rust(
                &self.root,
                path.to_path_buf(),
            )?))),
        }
    }

    /// Every admitted file git tracks (or would: untracked, not ignored),
    /// with its text; binary and deleted files hold no text and are skipped.
    pub(crate) fn tracked(&self) -> anyhow::Result<Vec<Tracked<'_>>> {
        let paths = &self.tracked;
        let texts = self.tracked_texts(paths)?;
        let mut out = Vec::with_capacity(paths.len());
        let mut next_text = texts.iter().peekable();
        for path in paths {
            if path.extension() == Some("rs") {
                if let Some(file) = self.rust_file(path) {
                    out.push(Tracked::Rust(file));
                }
            } else if let Some(text) = next_text.next_if(|t| &t.path == path) {
                out.push(Tracked::Text(text));
            }
        }
        Ok(out)
    }

    fn tracked_texts(&self, paths: &[Utf8PathBuf]) -> anyhow::Result<&[TextFile]> {
        if let Some(texts) = self.texts.get() {
            return Ok(texts);
        }
        let mut texts = Vec::new();
        for path in paths.iter().filter(|p| p.extension() != Some("rs")) {
            match std::fs::read_to_string(self.root.join(path)) {
                Ok(text) => texts.push(TextFile {
                    path: path.clone(),
                    text,
                }),
                // A binary file holds no text facts; a deleted tracked file holds none.
                Err(e) if matches!(e.kind(), ErrorKind::InvalidData | ErrorKind::NotFound) => {}
                Err(e) => return Err(e).with_context(|| format!("reading {path}")),
            }
        }
        Ok(self.texts.get_or_init(|| texts))
    }
}

impl Cargo {
    fn load(root: &Utf8Path) -> anyhow::Result<Self> {
        let metadata = workspace::metadata(root)?;
        let manifests = metadata
            .workspace_packages()
            .into_iter()
            .map(|package| {
                let path = &package.manifest_path;
                let text =
                    std::fs::read_to_string(path).with_context(|| format!("reading {path}"))?;
                let table = toml::from_str(&text).with_context(|| format!("parsing {path}"))?;
                Ok((path.clone(), table))
            })
            .collect::<anyhow::Result<Vec<_>>>()?;
        Ok(Self {
            metadata,
            manifests,
        })
    }
}

fn read_rust(root: &Utf8Path, path: Utf8PathBuf) -> anyhow::Result<RustFile> {
    let full = root.join(&path);
    let text = std::fs::read_to_string(&full).with_context(|| format!("reading {full}"))?;
    RustFile::parse(path, text).with_context(|| format!("parsing {full}"))
}

fn read_text(root: &Utf8Path, path: Utf8PathBuf) -> anyhow::Result<TextFile> {
    let full = root.join(&path);
    let text = std::fs::read_to_string(&full).with_context(|| format!("reading {full}"))?;
    Ok(TextFile { path, text })
}
