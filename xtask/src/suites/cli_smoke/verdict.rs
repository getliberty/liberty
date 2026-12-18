//! Typed assertion evaluator for `cli-smoke` steps: exit status, JSON
//! equality/subset matching, stdout/stderr substring checks, file checks,
//! and normalized NDJSON tarball round-trip comparison.

use std::collections::BTreeSet;
use std::time::Duration;

use camino::Utf8Path;
use serde_json::Value;

use super::archive::{canonicalize_value, compare_tarballs};
use super::check::Check;
use super::scenario::{ExpectExit, Step, TemplateVars};
use crate::report::{CaseBudget, Outcome};

/// Captured result of one CLI invocation.
pub(super) struct StepOutput {
    pub(super) exit_code: Option<i32>,
    pub(super) timed_out: bool,
    pub(super) elapsed: Duration,
    pub(super) timeout: Duration,
    pub(super) stdout: String,
    pub(super) stderr: String,
}

/// Evaluates `step`'s expected exit status and every [`Check`] against `output`.
pub(super) fn evaluate_step(
    step: &Step,
    output: &StepOutput,
    vars: &TemplateVars<'_>,
) -> anyhow::Result<Outcome> {
    if output.timed_out {
        return Ok(Outcome::hung(
            CaseBudget::new(output.timeout, output.timeout),
            output.elapsed,
        ));
    }
    if let Err(diff) = check_exit(step.exit, output) {
        return Ok(Outcome::Fail {
            expected: Some(format!("{:?}", step.exit).into()),
            actual: Some(format!("{:?}", output.exit_code).into()),
            diff,
        });
    }
    for check in &step.check {
        if let Err(diff) = evaluate_check(check, output, vars)? {
            return Ok(Outcome::Fail {
                expected: None,
                actual: None,
                diff,
            });
        }
    }
    Ok(Outcome::Pass)
}

fn check_exit(expected: ExpectExit, output: &StepOutput) -> Result<(), String> {
    let passed = match (expected, output.exit_code) {
        (ExpectExit::Zero, Some(0)) => true,
        (ExpectExit::NonZero, Some(code)) if code != 0 => true,
        _ => false,
    };
    if passed {
        return Ok(());
    }
    Err(format!(
        "expected exit {expected:?}, got {:?}\nstdout:\n{}\nstderr:\n{}",
        output.exit_code,
        output.stdout.trim(),
        output.stderr.trim()
    ))
}

fn evaluate_check(
    check: &Check,
    output: &StepOutput,
    vars: &TemplateVars<'_>,
) -> anyhow::Result<Result<(), String>> {
    match check {
        Check::JsonEquals { expected } => Ok(check_json(&output.stdout, expected, false)),
        Check::JsonSubset { expected } => Ok(check_json(&output.stdout, expected, true)),
        Check::TableColumns { rows } => Ok(check_columns(&output.stdout, rows)),
        Check::StdoutContains { text } => Ok(check_contains("stdout", &output.stdout, text)),
        Check::StderrContains { text } => Ok(check_contains("stderr", &output.stderr, text)),
        Check::OutputContains { text } => {
            let combined = format!("{}\n{}", output.stdout, output.stderr);
            Ok(check_contains("output", &combined, text))
        }
        Check::OutputNonEmpty => {
            if output.stdout.trim().is_empty() && output.stderr.trim().is_empty() {
                Ok(Err(
                    "expected non-empty error output, got empty stdout and stderr".to_owned(),
                ))
            } else {
                Ok(Ok(()))
            }
        }
        Check::FileExists { path } => Ok(check_file_exists(&vars.expand(path))),
        Check::TarballNdjsonEqual {
            left,
            right,
            ignore_fields,
            min_docs,
            asset_files,
        } => {
            let left_path = vars.expand(left);
            let right_path = vars.expand(right);
            compare_tarballs(
                Utf8Path::new(&left_path),
                Utf8Path::new(&right_path),
                ignore_fields,
                *min_docs,
                &asset_files
                    .iter()
                    .map(|file| vars.expand(file))
                    .collect::<Vec<_>>(),
            )
        }
    }
}

/// Compare every row in order, ignoring padding and columns outside the projection.
fn check_columns(stdout: &str, rows: &[Vec<String>]) -> Result<(), String> {
    // The pinned table printer emits ANSI styling even with NO_COLOR.
    let stdout = strip_ansi_escapes::strip_str(stdout);
    let width = rows.first().map_or(0, Vec::len);
    let actual: Vec<Vec<&str>> = stdout
        .lines()
        .filter_map(|line| line.trim().strip_prefix('│')?.strip_suffix('│'))
        .map(|line| line.split('│').take(width).map(str::trim).collect())
        .collect();
    if actual == rows {
        Ok(())
    } else {
        Err(format!(
            "table mismatch\nexpected: {rows:?}\nactual: {actual:?}"
        ))
    }
}

fn check_json(stdout: &str, expected_str: &str, subset: bool) -> Result<(), String> {
    let expected: Value = serde_json::from_str(expected_str)
        .map_err(|err| format!("invalid expected JSON `{expected_str}`: {err}"))?;
    let actual: Value = serde_json::from_str(stdout.trim()).map_err(|err| {
        format!(
            "stdout is not valid JSON: {err}\nstdout:\n{}",
            stdout.trim()
        )
    })?;
    if subset {
        assert_json_subset(&actual, &expected, "$")
    } else if canonicalize_value(actual.clone(), &BTreeSet::new(), 0)
        == canonicalize_value(expected.clone(), &BTreeSet::new(), 0)
    {
        Ok(())
    } else {
        Err(format!(
            "JSON mismatch\nexpected: {expected}\nactual:   {actual}"
        ))
    }
}

fn assert_json_subset(actual: &Value, expected: &Value, path: &str) -> Result<(), String> {
    match (actual, expected) {
        (Value::Object(act), Value::Object(exp)) => {
            for (key, exp_val) in exp {
                let Some(act_val) = act.get(key) else {
                    return Err(format!("missing key `{key}` at {path}"));
                };
                assert_json_subset(act_val, exp_val, &format!("{path}.{key}"))?;
            }
            Ok(())
        }
        (Value::Array(act), Value::Array(exp)) => {
            if act.len() != exp.len() {
                return Err(format!(
                    "array length mismatch at {path}: expected {}, got {}",
                    exp.len(),
                    act.len()
                ));
            }
            for (idx, (a, e)) in act.iter().zip(exp.iter()).enumerate() {
                assert_json_subset(a, e, &format!("{path}[{idx}]"))?;
            }
            Ok(())
        }
        _ if actual == expected => Ok(()),
        _ => Err(format!(
            "value mismatch at {path}: expected {expected}, got {actual}"
        )),
    }
}

fn check_contains(stream: &str, haystack: &str, needle: &str) -> Result<(), String> {
    if haystack.contains(needle) {
        Ok(())
    } else {
        Err(format!(
            "expected {stream} to contain {needle:?}\nactual {stream}:\n{}",
            haystack.trim()
        ))
    }
}

fn check_file_exists(path: &str) -> Result<(), String> {
    match std::fs::metadata(path) {
        Ok(meta) if meta.is_file() && meta.len() > 0 => Ok(()),
        Ok(_) => Err(format!("expected non-empty file at {path}")),
        Err(err) => Err(format!("expected file at {path}: {err}")),
    }
}

#[cfg(test)]
mod tests {
    use super::{check_columns, check_json};

    #[test]
    fn table_columns_match_complete_rows_and_reject_swapped_roles_or_extra_users() {
        let rows = vec![
            vec!["A".into(), "Admin".into()],
            vec!["B".into(), "Reader".into()],
        ];
        assert!(
            check_columns(
                "│ \x1b[37mA\x1b[0m │ Admin │ 1 │\n│ B │ Reader │ 2 │",
                &rows
            )
            .is_ok()
        );
        assert!(check_columns("│ A │ Reader │\n│ B │ Admin │", &rows).is_err());
        assert!(check_columns("│ A │ Admin │\n│ B │ Reader │\n│ C │ Admin │", &rows).is_err());
    }

    #[test]
    fn json_subset_matches_partial_objects_and_rejects_mismatches() {
        let actual = r#"{"_id":"a","title":"Hi","_rev":"abc","nested":{"x":1,"y":2}}"#;
        assert!(check_json(actual, r#"{"_id":"a","nested":{"x":1}}"#, true).is_ok());
        assert!(check_json(actual, r#"{"_id":"a","missing":true}"#, true).is_err());
        assert!(check_json(actual, r#"{"_id":"b"}"#, true).is_err());
    }
}
