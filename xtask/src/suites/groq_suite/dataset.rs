//! Resolving a dataset to its documents: inline, or the file `fetch` cached.

use anyhow::Context as _;
use camino::{Utf8Path, Utf8PathBuf};
use serde_json::Value;

use super::entry::Dataset;
use crate::suites::{Jobs, map_parallel};
use crate::upstream::FileName;

/// Where `fetch` caches the datasets of the checkout `dir`.
pub(super) fn datasets_dir(dir: &Utf8Path) -> Utf8PathBuf {
    dir.join("datasets")
}

/// Where `fetch` caches the documents of the dataset `id` below the checkout `dir`.
pub(super) fn cache_path(dir: &Utf8Path, id: &FileName) -> Utf8PathBuf {
    datasets_dir(dir).join(format!("{id}.json"))
}

/// Where `fetch` records why the dataset `id` could not be downloaded.
pub(super) fn unavailable_path(dir: &Utf8Path, id: &FileName) -> Utf8PathBuf {
    datasets_dir(dir).join(format!("{id}.unavailable"))
}

/// The documents of `dataset`, parsed on up to `jobs` threads; the error
/// says why they are unavailable.
pub(super) fn documents(
    dataset: Dataset,
    dir: &Utf8Path,
    jobs: Jobs,
) -> Result<Vec<Value>, String> {
    if let Some(documents) = dataset.documents {
        return Ok(documents);
    }
    let marker = unavailable_path(dir, &dataset.id);
    match std::fs::read_to_string(&marker) {
        Ok(reason) => return Err(format!("dataset {} unavailable: {reason}", dataset.id)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(format!("dataset {}: reading {marker}: {error}", dataset.id)),
    }
    let unavailable = |why: &dyn std::fmt::Display| {
        format!(
            "dataset {} is not fetched ({}): {why}",
            dataset.id, dataset.url
        )
    };
    let path = cache_path(dir, &dataset.id);
    let text = std::fs::read_to_string(&path).map_err(|e| unavailable(&format!("{path}: {e}")))?;
    parse_documents(&text, jobs).map_err(|e| unavailable(&format!("{e:#}")))
}

/// Parses a downloaded dataset: a JSON array of documents, or one document
/// per line (the lines in parallel: the movies dataset is 555k lines).
fn parse_documents(text: &str, jobs: Jobs) -> anyhow::Result<Vec<Value>> {
    if text.trim_start().starts_with('[') {
        return serde_json::from_str(text).context("parsing a JSON array of documents");
    }
    let lines: Vec<(usize, &str)> = text
        .lines()
        .filter(|line| !line.is_empty())
        .enumerate()
        .collect();
    map_parallel(lines, jobs, |(index, line)| {
        serde_json::from_str(line).with_context(|| format!("document on line {}", index + 1))
    })?
    .into_iter()
    .collect()
}
