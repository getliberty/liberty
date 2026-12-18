//! Discovery: the URL outputs the pinned `@sanity/image-url` tests expect,
//! read from its sources (never a hand list):
//!
//! - every string literal passed to `.toBe(…)` that holds a URL (`://`) in
//!   `test/*.ts`, named by the enclosing `test(…)`/`it(…)` and numbered from
//!   the second one in the same test (`<file>::<test> #2`); any other
//!   literal holding `/images/` or `/files/` must be a builder input
//!   (`url:`), else discovery fails (`classify.rs`);
//! - every string-valued entry of the vitest snapshots under
//!   `test/__snapshots__/` (`<file>::<snapshot key>`): whole URLs, or the
//!   query string of one when the test strips the path. A non-string
//!   snapshot that holds a CDN URL is an error.
//!
//! The expected values are literals in the sources, so reading them needs
//! no JavaScript runtime: the scanner below is the exporter.

use anyhow::Context as _;
use camino::{Utf8Path, Utf8PathBuf};

use super::classify::expected_urls;
use crate::report::{CaseId, SuiteId};

/// The suite's id: its key in `conformance/upstream.toml` and case ids.
pub(super) const SUITE_ID: &str = "image-url";
/// The test directory of the checkout.
const TEST_DIR: &str = "test";
/// Vitest's snapshot directory inside [`TEST_DIR`].
const SNAPSHOT_DIR: &str = "__snapshots__";
/// Every TypeScript source of the test directory, tests and fixtures alike.
const SOURCE_SUFFIX: &str = ".ts";
const SNAPSHOT_SUFFIX: &str = ".snap";

/// One expected URL output.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct UrlCase {
    pub(super) id: CaseId,
    /// `<file>::<test or snapshot key>`, as the id's local part.
    pub(super) name: String,
    /// The URL (or, for a path-stripped snapshot, its query string).
    pub(super) expected: String,
}

/// Every case of the checkout at `dir`, sorted by id; an error when there
/// is none (a checkout without cases is broken, not empty).
pub(super) fn cases(dir: &Utf8Path) -> anyhow::Result<Vec<UrlCase>> {
    let tests = dir.join(TEST_DIR);
    let mut found = Vec::new();
    for file in files_ending(&tests, SOURCE_SUFFIX)? {
        let text = read(&tests.join(&file))?;
        found.extend(
            expected_urls(&text)
                .with_context(|| format!("reading {tests}/{file}"))?
                .into_iter()
                .map(|(name, url)| (format!("{file}::{name}"), url)),
        );
    }
    let snapshots = tests.join(SNAPSHOT_DIR);
    for snap in files_ending(&snapshots, SNAPSHOT_SUFFIX)? {
        let file = snap.trim_end_matches(SNAPSHOT_SUFFIX);
        let text = read(&snapshots.join(&snap))?;
        found.extend(
            snapshot_strings(&text)
                .with_context(|| format!("reading {snapshots}/{snap}"))?
                .into_iter()
                .map(|(key, value)| (format!("{file}::{key}"), value)),
        );
    }
    anyhow::ensure!(
        !found.is_empty(),
        "{tests} holds no expected URL; is the checkout complete?"
    );
    let mut cases: Vec<UrlCase> = found
        .into_iter()
        .map(|(name, expected)| UrlCase {
            id: CaseId::new(SuiteId::new(SUITE_ID), name.clone()),
            name,
            expected,
        })
        .collect();
    cases.sort_by(|a, b| a.id.cmp(&b.id));
    if let Some(pair) = cases.windows(2).find(|pair| pair[0].id == pair[1].id) {
        anyhow::bail!("two expected URLs share the case id `{}`", pair[0].id);
    }
    Ok(cases)
}

/// The string-valued entries of a vitest snapshot file:
/// ``exports[`<key>`] = `"<value>"`;``. Other values (errors, objects)
/// are not URL outputs and are left out, unless they hold a CDN URL.
fn snapshot_strings(text: &str) -> anyhow::Result<Vec<(String, String)>> {
    let mut found = Vec::new();
    for entry in text.split("exports[`").skip(1) {
        let (key, rest) = entry
            .split_once("`] = `")
            .with_context(|| format!("snapshot entry without a value: {entry:.60}"))?;
        let (value, _) = rest
            .split_once("`;")
            .with_context(|| format!("snapshot `{key}` is not terminated"))?;
        if let Some(string) = value.strip_prefix('"').and_then(|v| v.strip_suffix('"')) {
            anyhow::ensure!(
                !string.contains('\\'),
                "snapshot `{key}` holds an escape; teach the reader its escapes before using it"
            );
            found.push((key.to_owned(), string.to_owned()));
        } else if value.contains("/images/") || value.contains("/files/") {
            anyhow::bail!("snapshot `{key}` holds a CDN URL in a value that is not a string");
        }
    }
    Ok(found)
}

/// The names of the files in `dir` ending with `suffix`, sorted.
fn files_ending(dir: &Utf8Path, suffix: &str) -> anyhow::Result<Vec<String>> {
    let mut names = Vec::new();
    for entry in dir
        .read_dir_utf8()
        .with_context(|| format!("listing {dir}"))?
    {
        let entry = entry.with_context(|| format!("listing {dir}"))?;
        let name = entry.file_name();
        if name.ends_with(suffix) {
            names.push(name.to_owned());
        }
    }
    names.sort();
    Ok(names)
}

fn read(path: &Utf8PathBuf) -> anyhow::Result<String> {
    std::fs::read_to_string(path).with_context(|| format!("reading {path}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_string_snapshots_only() {
        let text = "// Vitest Snapshot v1\n\nexports[`b > url 1`] = `\"https://x/images/p/d/a-1x1.png?w=1\"`;\n\nexports[`b > query 1`] = `\"w=1&h=2\"`;\n\nexports[`b > error 1`] = `[Error: no]`;\n";
        assert_eq!(
            snapshot_strings(text).unwrap(),
            [
                (
                    "b > url 1".into(),
                    "https://x/images/p/d/a-1x1.png?w=1".into()
                ),
                ("b > query 1".into(), "w=1&h=2".into()),
            ]
        );
    }

    #[test]
    fn a_snapshot_with_an_escape_or_a_non_string_url_is_an_error() {
        let text = "exports[`k`] = `\"a\\\"b\"`;\n";
        assert!(snapshot_strings(text).is_err());
        let text = "exports[`k`] = `{\"url\": \"https://c/images/p/d/a-1x1.png\"}`;\n";
        assert!(snapshot_strings(text).is_err());
    }
}
