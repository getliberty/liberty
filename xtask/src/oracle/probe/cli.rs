//! A CLI step: one run of the pinned Sanity CLI (`sanity <args>`) in the
//! probe's own run directory, and the archive it writes, if the fixture
//! keeps one. [`Cli::note`] makes it a [`Step`].

use serde::Serialize;

use super::step::{Action, Step};

/// One run of the pinned `sanity` binary, in placeholder form.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Cli {
    /// The arguments after `sanity` (`dataset`, `export`, `<dataset>`, …).
    pub(crate) sanity: Vec<String>,
    /// The archive the run writes, extracted into the fixture tree.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) keeps: Option<Archive>,
}

/// An archive a CLI run writes, and where its extracted files are kept.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Archive {
    /// The `.tar.gz` the run writes, relative to the run directory.
    pub(crate) file: String,
    /// The directory below [`fixture::DIR`](crate::oracle::fixture::DIR)
    /// that receives its extracted files (replaced whole on each recording).
    pub(crate) into: String,
}

impl Cli {
    /// `sanity` with `args`.
    pub(crate) fn sanity(args: &[&str]) -> Self {
        Self {
            sanity: args.iter().map(|arg| (*arg).to_owned()).collect(),
            keeps: None,
        }
    }

    /// The run writes the archive `file`; its files are kept in `into`.
    pub(crate) fn keeps(mut self, file: &str, into: &str) -> Self {
        self.keeps = Some(Archive {
            file: file.to_owned(),
            into: into.to_owned(),
        });
        self
    }

    /// The step this run makes, with the axis it varies.
    pub(crate) fn note(self, note: impl Into<String>) -> Step {
        Step::new(note.into(), Action::Cli(self))
    }
}
