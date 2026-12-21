//! The `lint:clippy` case. Clippy runs once with JSON output; every warning
//! is an error unless `.config/tidy-baseline.toml` lists it (rule
//! `clippy::<lint>` or `rustc::<lint>`, counted per file and lint), so a newly
//! enforced lint (Cargo.toml `[workspace.lints]`) lands with its existing
//! findings baselined and they may only shrink. An error (code that does not
//! compile, or a lint at `deny`) or a lint without a source location is never
//! baselined. A failed cargo run that reported no error (a build script, the
//! manifest or cargo itself failed) is the case's `Error`, whatever the
//! warnings: crates went unlinted.

use std::process::Output;

use camino::Utf8Path;
use cargo_metadata::Message;
use cargo_metadata::diagnostic::{Diagnostic, DiagnosticLevel};

use super::SUITE;
use crate::report::{CaseResult, Outcome};
use crate::tidy::{self, Finding};
use crate::verify::affected::Scope;
use crate::verify::cargo_step::{cargo, case, failure, packages};

/// Runs clippy over the workspace, or over the crates of `scope`, and judges
/// its findings against the baseline (a scoped run judges only the baseline
/// entries of files in its crates).
pub(super) fn clippy_case(root: &Utf8Path, scope: Option<&Scope>) -> anyhow::Result<CaseResult> {
    let mut args = vec!["clippy"];
    args.extend(packages(scope));
    args.extend(["--all-targets", "--message-format=json"]);
    let output = cargo(root, &args)?;
    let mut findings = Vec::new();
    let mut hard = Vec::new();
    let mut error_reported = false;
    for message in Message::parse_stream(output.stdout.as_slice()) {
        if let Message::CompilerMessage(m) = message? {
            error_reported |= is_error(m.message.level);
            judge(&m.message, &mut findings, &mut hard);
        }
    }
    // `--all-targets` checks a library twice (lib and its test harness), so
    // the same diagnostic can arrive twice.
    findings.sort();
    findings.dedup();
    let mut lines = hard;
    lines.extend(
        tidy::apply_baseline(root, None, findings, &|rule, path| {
            Finding::is_lint_rule(rule) && scope.is_none_or(|s| s.covers(path))
        })?
        .iter()
        .map(ToString::to_string),
    );
    let outcome = if !output.status.success() && !error_reported {
        lines.insert(0, unexplained_failure(&args, &output));
        Outcome::Error {
            message: lines.join("\n"),
        }
    } else if lines.is_empty() {
        Outcome::Pass
    } else {
        failure(lines.join("\n"))
    };
    Ok(case(SUITE, "clippy", outcome))
}

/// Whether a diagnostic at `level` fails the build. [`judge`] reports every
/// such diagnostic as a hard error, so it explains a failed exit.
fn is_error(level: DiagnosticLevel) -> bool {
    matches!(level, DiagnosticLevel::Error | DiagnosticLevel::Ice)
}

/// What a cargo run that failed without reporting an error did, and what to do.
fn unexplained_failure(args: &[&str], output: &Output) -> String {
    let stderr = String::from_utf8_lossy(&output.stderr);
    format!(
        "`cargo {}` failed ({}) without reporting a compile error: a build script, the \
         manifest or cargo itself failed, so crates went unlinted:\n{}\nfix: fix that \
         failure (cargo's output above), then rerun `cargo xtask verify --stage lint`",
        args.join(" "),
        output.status,
        stderr.trim(),
    )
}

/// Sorts one diagnostic into a baselinable finding (a warning-level lint with
/// a code and a primary span) or a hard error (an error, including a lint at
/// `deny`, which stops its crate and every crate that depends on it, or a
/// warning without a location or without a lint code, which no baseline entry
/// could name).
fn judge(d: &Diagnostic, findings: &mut Vec<Finding>, hard: &mut Vec<String>) {
    // rustc error codes (`E0308`) are compile errors, never lints.
    let lint = d
        .code
        .as_ref()
        .map(|c| c.code.as_str())
        .filter(|c| !(c.starts_with('E') && c[1..].chars().all(|d| d.is_ascii_digit())));
    let span = d.spans.iter().find(|s| s.is_primary);
    match (&d.level, lint, span) {
        (level, _, _) if is_error(*level) => {
            hard.push(d.rendered.clone().unwrap_or_else(|| d.message.clone()));
        }
        (DiagnosticLevel::Warning, Some(lint), Some(span)) => {
            let message = format!(
                "{lint}: {}; fix it (or `#[expect({lint}, reason = \"...\")]`)",
                d.message
            );
            match u32::try_from(span.line_start) {
                Ok(line) => findings
                    .push(Finding::lint(span.file_name.as_str(), lint, message).at_line(line)),
                Err(error) => hard.push(format!(
                    "{}:{}: {message} (line number unusable: {error})",
                    span.file_name, span.line_start
                )),
            }
        }
        // A lint without a location, or a located warning without a lint code:
        // no baseline entry could name either.
        (DiagnosticLevel::Warning, Some(_), None) | (DiagnosticLevel::Warning, None, Some(_)) => {
            hard.push(d.rendered.clone().unwrap_or_else(|| d.message.clone()));
        }
        // Notes, help and span-less summary warnings ("N warnings emitted")
        // carry no finding.
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use camino::Utf8Path;
    use cargo_metadata::diagnostic::Diagnostic;

    use super::{clippy_case, judge};
    use crate::report::Outcome;

    fn write(root: &Utf8Path, path: &str, text: &str) {
        let path = root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    /// A one-crate workspace whose build script warns (`unused_variables`,
    /// baselined) and then exits with `exit_code`. The package is named by
    /// that code: runs that share a `CARGO_TARGET_DIR` never reuse the
    /// other's build.
    fn workspace_with_build_script(root: &Utf8Path, exit_code: u8) {
        write(
            root,
            "Cargo.toml",
            "[workspace]\nmembers = [\"a\"]\nresolver = \"3\"\n",
        );
        write(
            root,
            "a/Cargo.toml",
            &format!("[package]\nname = \"exits-{exit_code}\"\nedition = \"2024\"\n"),
        );
        write(root, "a/src/lib.rs", "pub fn f() {}\n");
        write(
            root,
            "a/build.rs",
            &format!(
                "fn main() {{\n    let unused = 1;\n    std::process::exit({exit_code});\n}}\n"
            ),
        );
        write(
            root,
            ".config/tidy-baseline.toml",
            "[[finding]]\nrule = \"rustc::unused_variables\"\npath = \"a/build.rs\"\ncount = 1\n",
        );
    }

    #[test]
    fn a_failed_cargo_run_is_an_error_even_with_baselined_warnings() {
        let tmp = tempfile::tempdir().unwrap();
        let root = Utf8Path::from_path(tmp.path()).unwrap();
        workspace_with_build_script(root, 1);
        let result = clippy_case(root, None).unwrap();
        match result.outcome {
            Outcome::Error { message } => {
                assert!(
                    message.contains("failed to run custom build command"),
                    "{message}"
                );
            }
            other => panic!("expected an error, got {other:?}"),
        }
    }

    #[test]
    fn baselined_warnings_alone_pass() {
        let tmp = tempfile::tempdir().unwrap();
        let root = Utf8Path::from_path(tmp.path()).unwrap();
        workspace_with_build_script(root, 0);
        let result = clippy_case(root, None).unwrap();
        assert!(
            matches!(result.outcome, Outcome::Pass),
            "{:?}",
            result.outcome
        );
    }

    fn diagnostic(level: &str, code: Option<&str>) -> Diagnostic {
        with_span(level, code, true)
    }

    fn with_span(level: &str, code: Option<&str>, span: bool) -> Diagnostic {
        let code = code.map_or("null".to_owned(), |c| {
            format!("{{\"code\":\"{c}\",\"explanation\":null}}")
        });
        let spans = if span {
            r#"[{"file_name":"crates/a/src/lib.rs","byte_start":0,"byte_end":1,"line_start":7,"line_end":7,"column_start":1,"column_end":2,"is_primary":true,"text":[],"label":null,"suggested_replacement":null,"suggestion_applicability":null,"expansion":null}]"#
        } else {
            "[]"
        };
        serde_json::from_str(&format!(
            r#"{{"message":"m","code":{code},"level":"{level}","spans":{spans},"children":[],"rendered":"r"}}"#
        ))
        .unwrap()
    }

    #[test]
    fn lint_warnings_are_findings_and_uncoded_errors_are_hard() {
        let (mut findings, mut hard) = (Vec::new(), Vec::new());
        judge(
            &diagnostic("warning", Some("clippy::let_underscore_untyped")),
            &mut findings,
            &mut hard,
        );
        judge(&diagnostic("error", None), &mut findings, &mut hard);
        judge(
            &diagnostic("error", Some("E0308")),
            &mut findings,
            &mut hard,
        );
        judge(
            &diagnostic("error", Some("clippy::allow_attributes")),
            &mut findings,
            &mut hard,
        );
        judge(&diagnostic("note", None), &mut findings, &mut hard);
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].line, Some(7));
        assert_eq!(
            findings[0].baseline_rule(),
            "clippy::let_underscore_untyped"
        );
        assert_eq!(hard, ["r", "r", "r"], "a lint at `deny` is never baselined");
    }

    #[test]
    fn a_lint_without_a_location_is_hard_not_dropped() {
        let (mut findings, mut hard) = (Vec::new(), Vec::new());
        judge(
            &with_span("warning", Some("unused_crate_dependencies"), false),
            &mut findings,
            &mut hard,
        );
        judge(&with_span("warning", None, false), &mut findings, &mut hard);
        assert_eq!(findings, []);
        assert_eq!(
            hard,
            ["r"],
            "the summary warning has no code and is no finding"
        );
    }

    /// Only span-less summaries are dropped: a located warning without a lint
    /// code names no baselinable rule, so it is hard.
    #[test]
    fn a_located_warning_without_a_lint_code_is_hard_not_dropped() {
        let (mut findings, mut hard) = (Vec::new(), Vec::new());
        judge(&diagnostic("warning", None), &mut findings, &mut hard);
        judge(
            &diagnostic("warning", Some("E0133")),
            &mut findings,
            &mut hard,
        );
        judge(&diagnostic("help", None), &mut findings, &mut hard);
        assert_eq!(findings, []);
        assert_eq!(hard, ["r", "r"]);
    }
}
