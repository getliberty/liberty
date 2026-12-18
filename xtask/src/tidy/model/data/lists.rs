//! The conformance data the rules share: the expectations lists (now and at
//! the base revision) and the upstream lock, each read and parsed once per
//! run for `expectations` and `suite-leak`.

use anyhow::Context as _;
use camino::Utf8Path;

use super::files::Files;
use super::history::History;
use crate::expectations::Expectations;
use crate::suites;
use crate::tidy::model::Model;
use crate::upstream::SuiteLock;

impl Model {
    /// The expectations lists of the registered suites, now and at the base
    /// (read on first use).
    pub(crate) fn expectations(&self) -> anyhow::Result<&Lists> {
        if let Some(lists) = self.lists.get() {
            return Ok(lists);
        }
        let lists = Lists::load(&self.files, &self.history, &self.base, &suites::ids())?;
        Ok(self.lists.get_or_init(|| lists))
    }

    /// The working tree's upstream lock (read on first use).
    pub(crate) fn lock(&self) -> anyhow::Result<&Lock> {
        if let Some(lock) = self.lock.get() {
            return Ok(lock);
        }
        let lock = Lock::load(&self.files)?;
        Ok(self.lock.get_or_init(|| lock))
    }
}

/// The expectations lists.
pub(crate) struct Lists {
    /// The suite of every `<suite>.toml` in [`Expectations::DIR`], sorted,
    /// registered or not.
    pub(crate) files: Vec<String>,
    /// The lists of the registered suites in the working tree.
    pub(crate) now: Expectations,
    /// The lists of the registered suites at the base revision.
    pub(crate) base: Expectations,
}

impl Lists {
    pub(super) fn load(
        files: &Files,
        history: &History,
        base: &str,
        known: &[&str],
    ) -> anyhow::Result<Self> {
        let suites: Vec<String> = files
            .entries(Utf8Path::new(Expectations::DIR))?
            .into_iter()
            .filter_map(|entry| entry.name.strip_suffix(".toml").map(str::to_owned))
            .collect();
        let mut now = Expectations::default();
        for suite in suites.iter().filter(|s| known.contains(&s.as_str())) {
            let path = list_path(suite);
            let text = files.required(path.as_str().into())?;
            let list = Expectations::parse(&text, suite, known)
                .with_context(|| format!("parsing {path}"))?;
            now.cases.extend(list.cases);
        }
        Ok(Self {
            files: suites,
            now,
            base: lists_at(history, base, known)?,
        })
    }
}

/// The lists of `known` suites at revision `rev`; a missing list is empty.
pub(crate) fn lists_at(
    history: &History,
    rev: &str,
    known: &[&str],
) -> anyhow::Result<Expectations> {
    let mut lists = Expectations::default();
    for suite in known {
        let path = list_path(suite);
        if let Some(text) = history.file_at(rev, &path)? {
            let parsed = Expectations::parse(&text, suite, known)
                .with_context(|| format!("parsing {path} at {rev}"))?;
            lists.cases.extend(parsed.cases);
        }
    }
    Ok(lists)
}

/// The path of `suite`'s list, relative to the root.
pub(crate) fn list_path(suite: &str) -> String {
    format!("{}/{}", Expectations::DIR, Expectations::file_name(suite))
}

/// The working tree's upstream lock ([`SuiteLock::PATH`]).
pub(crate) enum Lock {
    Missing,
    /// It does not parse strictly; the error, with its causes.
    Invalid(String),
    Valid(SuiteLock),
}

impl Lock {
    pub(super) fn load(files: &Files) -> anyhow::Result<Self> {
        let Some(text) = files.text(SuiteLock::PATH.into())? else {
            return Ok(Self::Missing);
        };
        Ok(match SuiteLock::parse(&text) {
            Ok(lock) => Self::Valid(lock),
            Err(error) => Self::Invalid(format!("parsing {}: {error:#}", SuiteLock::PATH)),
        })
    }
}
