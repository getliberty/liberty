//! The clones in the workspace's code, as the pinned jscpd (`.config/tools.toml`)
//! finds them: copied token runs (Type-1) and functions whose normalized
//! syntax trees are nearly the same (Type-3), over Rust (`crates/`, `xtask/`)
//! and the console's TypeScript (`apps/console/src/`). One jscpd run per tidy
//! run, read on first use and shared; a narrowed run still scans every file,
//! so a new copy of an untouched file is found. This file is the one home of
//! the calibration.

use std::sync::atomic::{AtomicU32, Ordering};

use anyhow::Context as _;
use camino::{Utf8Path, Utf8PathBuf};
use serde::Deserialize;

use crate::process as exec;
use crate::{setup, workspace};

/// The directories jscpd scans, relative to the root.
pub(crate) const SCANNED: &[&str] = &["crates", "xtask", "apps/console/src"];

/// The fewest tokens a clone of either kind needs: below it, idiomatic
/// shapes (an enum's `as_str` match, a two-field constructor) match.
const MIN_TOKENS: u32 = 50;

/// The fewest syntax-tree nodes a function needs for the AST comparison.
const MIN_NODES: &str = "40";

/// The lowest share of syntax subtrees two functions have in common to be a
/// near-copy: at 0.85 one error type's `Display` matches another's.
const MIN_SIMILARITY: &str = "0.9";

/// Files never scanned: tests, benches, fixtures and generated code.
const IGNORED: &str = "**/tests/**,**/benches/**,**/fixtures/**,**/*.test.*,**/*.spec.*,**/generated/**,**/routeTree.gen.ts";

/// Code that is never a clone: Rust `use` items and TypeScript imports.
const SKIPPED: &str =
    r#"(?m)^\s*(pub(\([a-z]+\))? )?use [^;]+;,(?m)^import [^;]*?from\s*["'][^"']+["'];?"#;

/// Distinguishes the report directories of concurrent runs in one process.
static RUN: AtomicU32 = AtomicU32::new(0);

/// How alike two spans are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Likeness {
    /// The same tokens.
    Copy,
    /// Functions whose normalized syntax trees share `percent` % of their subtrees.
    Similar { percent: u32 },
}

/// A run of lines in one file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Span {
    /// Relative to the root.
    pub(crate) path: Utf8PathBuf,
    pub(crate) first: u32,
    pub(crate) last: u32,
}

/// Two spans that are one implementation written twice.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Duplicate {
    pub(crate) likeness: Likeness,
    pub(crate) tokens: u32,
    pub(crate) spans: [Span; 2],
}

/// Every clone at the calibration above in the code below `root`; none when
/// `root` has none of [`SCANNED`].
pub(crate) fn find(root: &Utf8Path) -> anyhow::Result<Vec<Duplicate>> {
    let scanned: Vec<&str> = SCANNED
        .iter()
        .copied()
        .filter(|dir| root.join(dir).is_dir())
        .collect();
    if scanned.is_empty() {
        return Ok(Vec::new());
    }
    let home = workspace::root()?;
    let tool = setup::installed_tool(&home, &workspace::vendor_dir(&home)?, setup::JSCPD)?;
    let run = RUN.fetch_add(1, Ordering::Relaxed);
    let dir = Utf8PathBuf::try_from(std::env::temp_dir())?
        .join(format!("liberty-tidy-jscpd-{}-{run}", std::process::id()));
    crate::fs::reset_dir(&dir)?;
    let report = scan(&tool, root, &scanned, &dir);
    let removed =
        std::fs::remove_dir_all(&dir).with_context(|| format!("removing jscpd's report {dir}"));
    let report = crate::cleanup::finish(report, removed, "removing jscpd's report")?;
    parse(&report)
}

/// Runs jscpd over `scanned` and returns its JSON report.
fn scan(
    tool: &Utf8Path,
    root: &Utf8Path,
    scanned: &[&str],
    dir: &Utf8Path,
) -> anyhow::Result<String> {
    exec::output(
        exec::tool(tool)
            .current_dir(root)
            .args(scanned)
            .args(["--format", "rust,typescript,tsx", "--min-tokens"])
            .arg(MIN_TOKENS.to_string())
            .args(["--min-nodes", MIN_NODES])
            .arg(format!("--similarity={MIN_SIMILARITY}"))
            .args(["--ignore", IGNORED, "--ignore-pattern", SKIPPED])
            .args(["--reporters", "json", "--output"])
            .arg(dir)
            .args(["--silent", "--no-tips", "--no-colors"]),
    )
    .context("running jscpd for tidy's near-duplicate rule")?;
    let path = dir.join("jscpd-report.json");
    std::fs::read_to_string(&path).with_context(|| format!("reading jscpd's report {path}"))
}

#[derive(Deserialize)]
struct Report {
    duplicates: Vec<Reported>,
}

/// One clone as jscpd's JSON report lists it.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Reported {
    kind: Kind,
    tokens: u32,
    similarity: Option<f64>,
    first_file: Place,
    second_file: Place,
}

/// The kinds the calibration enables; any other is an error, not a skip.
#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Kind {
    Exact,
    Similar,
}

#[derive(Deserialize)]
struct Place {
    name: Utf8PathBuf,
    start: u32,
    end: u32,
}

impl From<Place> for Span {
    fn from(place: Place) -> Self {
        Self {
            path: place.name,
            first: place.start,
            last: place.end,
        }
    }
}

/// The clones of a jscpd JSON report of at least [`MIN_TOKENS`] tokens.
fn parse(report: &str) -> anyhow::Result<Vec<Duplicate>> {
    let report: Report = serde_json::from_str(report).context("parsing jscpd's JSON report")?;
    report
        .duplicates
        .into_iter()
        .filter(|clone| clone.tokens >= MIN_TOKENS)
        .map(|clone| {
            let likeness = match (clone.kind, clone.similarity) {
                (Kind::Exact, _) => Likeness::Copy,
                (Kind::Similar, Some(share)) => Likeness::Similar {
                    percent: percent(share)?,
                },
                (Kind::Similar, None) => {
                    anyhow::bail!("jscpd reported a similar clone without a similarity")
                }
            };
            Ok(Duplicate {
                likeness,
                tokens: clone.tokens,
                spans: [clone.first_file.into(), clone.second_file.into()],
            })
        })
        .collect()
}

/// `share` (in `[0, 1]`) as a whole percentage, rounded down; found among
/// the 101 candidates, so no float is cast.
fn percent(share: f64) -> anyhow::Result<u32> {
    (0..=100u32)
        .rev()
        .find(|&percent| f64::from(percent) <= share * 100.0)
        .filter(|_| share <= 1.0)
        .with_context(|| format!("jscpd reported a similarity of {share}, outside [0, 1]"))
}

#[cfg(test)]
mod tests {
    use super::{Duplicate, Likeness, Span, parse};

    fn report(clones: &str) -> String {
        format!(r#"{{"duplicates": [{clones}], "statistics": {{}}}}"#)
    }

    fn place(name: &str, start: u32, end: u32) -> String {
        format!(
            r#"{{"name": "{name}", "start": {start}, "end": {end}, "startLoc": {{}}, "endLoc": {{}}}}"#
        )
    }

    fn clone(kind: &str, tokens: u32, similarity: &str) -> String {
        format!(
            r#"{{"kind": "{kind}", "tokens": {tokens}, {similarity} "format": "rust", "lines": 3, "fragment": "x", "firstFile": {}, "secondFile": {}}}"#,
            place("crates/a/src/x.rs", 3, 9),
            place("xtask/src/y.rs", 10, 16)
        )
    }

    #[test]
    fn a_report_reads_as_typed_duplicates_of_at_least_the_minimum_size() {
        let text = report(
            &[
                clone("exact", 121, ""),
                clone("similar", 60, r#""similarity": 0.917, "method": "ast","#),
                clone("similar", 49, r#""similarity": 1.0,"#),
            ]
            .join(","),
        );
        let span = |path: &str, first, last| Span {
            path: path.into(),
            first,
            last,
        };
        let spans = [
            span("crates/a/src/x.rs", 3, 9),
            span("xtask/src/y.rs", 10, 16),
        ];
        assert_eq!(
            parse(&text).unwrap(),
            [
                Duplicate {
                    likeness: Likeness::Copy,
                    tokens: 121,
                    spans: spans.clone(),
                },
                Duplicate {
                    likeness: Likeness::Similar { percent: 91 },
                    tokens: 60,
                    spans,
                },
            ]
        );
    }

    #[test]
    fn a_kind_the_calibration_does_not_enable_or_a_bad_similarity_is_an_error() {
        assert!(parse(&report(&clone("semantic", 80, ""))).is_err());
        assert!(parse(&report(&clone("similar", 80, ""))).is_err());
        assert!(parse(&report(&clone("similar", 80, r#""similarity": 1.5,"#))).is_err());
        assert!(parse("not json").is_err());
    }
}
