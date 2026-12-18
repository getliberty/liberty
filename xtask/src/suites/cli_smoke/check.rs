//! Typed CLI step assertions and validation of their configuration.

use anyhow::{Context as _, ensure};
use serde::Deserialize;

/// One typed assertion applied after a step exits.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub(super) enum Check {
    /// Stdout parses as JSON equal to `expected`.
    JsonEquals { expected: String },
    /// Stdout parses as JSON containing every field/element in `expected`.
    JsonSubset { expected: String },
    /// The leading cells of every rendered table row, including the header.
    TableColumns { rows: Vec<Vec<String>> },
    /// Stdout contains `text`.
    StdoutContains { text: String },
    /// Stderr contains `text`.
    StderrContains { text: String },
    /// Combined stdout + stderr contains `text`.
    OutputContains { text: String },
    /// Combined stdout + stderr contains at least one non-whitespace byte.
    OutputNonEmpty,
    /// File exists at `path` and is non-empty.
    FileExists { path: String },
    /// Two `.tar.gz` dataset exports contain identical normalized NDJSON documents.
    TarballNdjsonEqual {
        left: String,
        right: String,
        #[serde(default)]
        ignore_fields: Vec<String>,
        #[serde(default)]
        min_docs: Option<usize>,
        /// When supplied, both exports must contain exactly these binaries.
        #[serde(default)]
        asset_files: Vec<String>,
    },
}

pub(super) fn validate_check(
    check: &Check,
    scenario_id: &str,
    step_id: &str,
) -> anyhow::Result<()> {
    match check {
        Check::JsonEquals { expected } | Check::JsonSubset { expected } => {
            serde_json::from_str::<serde_json::Value>(expected).with_context(|| {
                format!("invalid expected JSON in step `{scenario_id}::{step_id}`")
            })?;
        }
        Check::TableColumns { rows } => {
            ensure!(
                rows.first()
                    .is_some_and(|header| !header.is_empty()
                        && rows.iter().all(|row| row.len() == header.len())),
                "expected a non-empty rectangular table in step `{scenario_id}::{step_id}`"
            );
        }
        Check::StdoutContains { text }
        | Check::StderrContains { text }
        | Check::OutputContains { text } => {
            ensure!(
                !text.is_empty(),
                "empty substring assertion in step `{scenario_id}::{step_id}`"
            );
        }
        Check::FileExists { path } => {
            ensure!(
                !path.trim().is_empty(),
                "empty file-exists path in step `{scenario_id}::{step_id}`"
            );
        }
        Check::TarballNdjsonEqual { left, right, .. } => {
            ensure!(
                !left.trim().is_empty() && !right.trim().is_empty(),
                "empty tarball path in step `{scenario_id}::{step_id}`"
            );
        }
        Check::OutputNonEmpty => {}
    }
    Ok(())
}
