//! The `lint:shear` case: cargo-shear finds unused, misplaced and unused
//! workspace dependencies in every member, target and cfg branch, from the
//! source alone (no build). Its errors fail the case; its warnings (unlinked
//! files, unused optional dependencies) go to stderr. Empty files are tidy's
//! `placeholder` rule's to report.

use std::fmt;
use std::io::Write as _;

use camino::Utf8Path;
use serde::Deserialize;

use super::SUITE;
use crate::process;
use crate::report::{CaseResult, Outcome};
use crate::verify::cargo_step::{case, combined_output, failure};

/// What to do about an error finding, the last line of a failure.
const FIX: &str = "fix: `cargo shear --fix`; a false positive (e.g. a dependency only a macro \
                   names) goes in `[package.metadata.cargo-shear] ignored`, with a reason comment";

/// The finding code of an empty source file, which tidy reports instead.
const EMPTY_FILES: &str = "shear/empty_files";

/// `cargo-shear --format json` (the fields this case reads).
#[derive(Deserialize)]
struct Report {
    findings: Vec<Finding>,
}

#[derive(Deserialize)]
struct Finding {
    code: String,
    severity: Severity,
    message: String,
    file: Option<String>,
    help: Option<String>,
}

#[derive(Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum Severity {
    Error,
    Warning,
}

impl fmt::Display for Finding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(file) = &self.file {
            write!(f, "{file}: ")?;
        }
        // A file finding lists its files on the lines after the first.
        let code = &self.code;
        match self.message.split_once('\n') {
            Some((head, files)) => write!(f, "{code}: {head}: {}", files.replace('\n', ", "))?,
            None => write!(f, "{code}: {}", self.message)?,
        }
        match &self.help {
            Some(help) => write!(f, " ({help})"),
            None => Ok(()),
        }
    }
}

/// Runs cargo-shear over the workspace at `root`: passes unless it reports
/// an error. A failed exit without an error finding, or output that is no
/// report, fails with what it printed.
pub(super) fn shear_case(root: &Utf8Path) -> anyhow::Result<CaseResult> {
    let shear = crate::setup::find_tool(crate::setup::SHEAR)?;
    let output = process::capture(
        process::tool(&shear)
            .args(["--format", "json"])
            .current_dir(root),
    )?;
    let report = match serde_json::from_slice::<Report>(&output.stdout) {
        Ok(report) => report,
        Err(error) => {
            let printed = combined_output(&output);
            let message = format!("{shear} printed no JSON report ({error}): {printed}");
            return Ok(case(SUITE, "shear", failure(message)));
        }
    };
    let (errors, warnings): (Vec<_>, Vec<_>) = report
        .findings
        .into_iter()
        .partition(|finding| finding.severity == Severity::Error);
    let mut stderr = std::io::stderr().lock();
    for warning in warnings.iter().filter(|w| w.code != EMPTY_FILES) {
        writeln!(stderr, "cargo-shear: {warning}")?;
    }
    let outcome = if !errors.is_empty() {
        let mut lines: Vec<String> = errors.iter().map(ToString::to_string).collect();
        lines.push(FIX.to_owned());
        failure(lines.join("\n"))
    } else if output.status.success() {
        Outcome::Pass
    } else {
        failure(combined_output(&output))
    };
    Ok(case(SUITE, "shear", outcome))
}

#[cfg(test)]
mod tests {
    use camino::Utf8Path;

    use super::shear_case;
    use crate::report::Outcome;

    fn write(root: &Utf8Path, path: &str, text: &str) {
        let path = root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn package(name: &str, dependencies: &str) -> String {
        format!(
            "[package]\nname = \"{name}\"\nedition = \"2024\"\n\n[dependencies]\n{dependencies}"
        )
    }

    /// Member `a` declares member `b`; an empty file in `b` is a warning.
    #[test]
    fn an_unused_dependency_fails_and_warnings_pass() {
        let tmp = tempfile::tempdir().unwrap();
        let root = Utf8Path::from_path(tmp.path()).unwrap();
        write(
            root,
            "Cargo.toml",
            "[workspace]\nmembers = [\"a\", \"b\"]\nresolver = \"3\"\n",
        );
        write(
            root,
            "a/Cargo.toml",
            &package("a", "b = { path = \"../b\" }\n"),
        );
        write(root, "a/src/lib.rs", "pub fn f() {}\n");
        write(root, "b/Cargo.toml", &package("b", ""));
        write(root, "b/src/lib.rs", "mod later;\npub fn g() {}\n");
        write(root, "b/src/later.rs", "");

        let unused = shear_case(root).unwrap();
        assert_eq!(unused.id.to_string(), "lint:shear");
        match unused.outcome {
            Outcome::Fail { diff, .. } => assert!(diff.contains("unused dependency `b`"), "{diff}"),
            other => panic!("expected a failure, got {other:?}"),
        }

        write(root, "a/src/lib.rs", "pub use b::g;\n");
        let used = shear_case(root).unwrap();
        assert!(matches!(used.outcome, Outcome::Pass), "{:?}", used.outcome);
    }
}
