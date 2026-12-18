//! The `error-swallow` rule over Rust: every [`Problem`] of every product
//! and tooling file becomes a finding, or a counted `error-ok` opt-out.

use super::visitor::{Problem, problems};
use crate::tidy::model::{Model, RustFile};
use crate::tidy::rules::TidyRule;
use crate::tidy::{Finding, Rule};

/// The marker of an opt-out comment.
const MARKER: &str = "error-ok:";

/// `error-swallow` (Rust): see the module header of [`super`].
pub(crate) struct ErrorSwallow;

impl TidyRule for ErrorSwallow {
    fn id(&self) -> &'static str {
        "error-swallow"
    }

    fn description(&self) -> &'static str {
        "errors are never silent: no catch-all `Err` arm, `.ok();`, `let _ =`, `_ =`, dropped error, error-ignoring closure or defaulted `Result` in crates/*/src and xtask/src"
    }

    fn check(&self, model: &Model) -> anyhow::Result<Vec<Finding>> {
        let mut findings = Vec::new();
        for file in model.code_files() {
            let Ok(ast) = &file.ast else {
                // Reported by `rust-parse`; nothing to judge without an AST.
                continue;
            };
            for problem in problems(file, ast) {
                findings.push(finding(file, &problem));
            }
        }
        findings.sort();
        findings.dedup();
        Ok(findings)
    }
}

fn finding(file: &RustFile, problem: &Problem) -> Finding {
    let error = |line: u32, rule: Rule, message: &str| {
        Finding::error(&file.path, rule, message).at_line(line)
    };
    match opt_out(file, problem.first, problem.line) {
        Some((line, true)) => error(
            line,
            Rule::ErrorOptOut,
            "`// error-ok:` opt-out; every opt-out is counted in .config/tidy-baseline.toml (rule `error-ok`), which may only shrink",
        ),
        Some((line, false)) => error(line, Rule::ErrorSwallow, "`// error-ok:` needs a reason"),
        None => error(
            problem.line,
            Rule::ErrorSwallow,
            &format!(
                "{}; handle, propagate or report the error, or justify it with `// error-ok: <reason>`",
                problem.what
            ),
        ),
    }
}

/// The `// error-ok:` comment for the statement on lines `first..=last`: on
/// one of its lines, or in the comment lines directly above. `(line, has
/// a reason)`. Only real comments count (never a string literal).
fn opt_out(file: &RustFile, first: u32, last: u32) -> Option<(u32, bool)> {
    let marker = |line: u32| {
        file.tokens
            .comments
            .iter()
            .filter(|c| c.first <= line && line <= c.last)
            .find_map(|c| {
                let (_, reason) = c.text.split_once(MARKER)?;
                let reason = reason.trim().trim_end_matches("*/").trim();
                Some((line, !reason.is_empty()))
            })
    };
    let comments_above = (1..first).rev().take_while(|&n| {
        file.line(n)
            .is_some_and(|l| l.trim_start().starts_with("//"))
    });
    (first..=last).chain(comments_above).find_map(marker)
}
