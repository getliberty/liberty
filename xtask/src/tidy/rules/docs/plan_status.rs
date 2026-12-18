//! `plan-status`: line 3 of every tracked plan is
//! `Status: active` or `Status: done (<merge sha>)`, so an agent skips a
//! finished plan unless it is named instead of following a superseded step
//! (agentic/stale-plans).

use camino::Utf8Path;

use crate::tidy::model::{Model, Tracked};
use crate::tidy::rules::TidyRule;
use crate::tidy::{Finding, Rule};

/// The plans' directory.
const PLANS_DIR: &str = "docs/superpowers/plans/";

/// The line that carries the status.
const STATUS_LINE: u32 = 3;

/// `plan-status`.
pub(crate) struct PlanStatus;

impl TidyRule for PlanStatus {
    fn id(&self) -> &'static str {
        "plan-status"
    }

    fn description(&self) -> &'static str {
        "line 3 of every plan is `Status: active` or `Status: done (<merge sha>)`"
    }

    fn check(&self, model: &Model) -> anyhow::Result<Vec<Finding>> {
        let mut findings = Vec::new();
        for tracked in model.tracked()? {
            let Tracked::Text(file) = tracked else {
                continue;
            };
            if is_plan(&file.path) && !has_status(&file.text) {
                findings.push(
                    Finding::error(
                        &file.path,
                        Rule::PlanStatus,
                        format!(
                            "a plan's line {STATUS_LINE} is `Status: active` or `Status: done (<merge sha>)`; \
                             add it below the title and its blank line"
                        ),
                    )
                    .at_line(STATUS_LINE),
                );
            }
        }
        Ok(findings)
    }
}

/// Whether `path` is a plan (a Markdown file directly in [`PLANS_DIR`]).
fn is_plan(path: &Utf8Path) -> bool {
    path.extension() == Some("md")
        && path
            .as_str()
            .strip_prefix(PLANS_DIR)
            .is_some_and(|name| !name.contains('/'))
}

/// Whether line [`STATUS_LINE`] of `text` is a status.
fn has_status(text: &str) -> bool {
    let Some(line) = text.lines().nth(STATUS_LINE as usize - 1) else {
        return false;
    };
    match line.strip_prefix("Status: ") {
        Some("active") => true,
        Some(done) => done
            .strip_prefix("done (")
            .and_then(|rest| rest.strip_suffix(')'))
            .is_some_and(|sha| {
                (7..=40).contains(&sha.len()) && sha.bytes().all(|b| b.is_ascii_hexdigit())
            }),
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use camino::Utf8Path;

    use super::{has_status, is_plan};

    #[test]
    fn line_three_is_active_or_done_with_a_sha() {
        assert!(has_status("# Plan\n\nStatus: active\n"));
        assert!(has_status("# Plan\n\nStatus: done (d3c4374)\n"));
        for text in [
            "# Plan\n\n> For agentic workers\n",
            "# Plan\nStatus: active\n",
            "# Plan\n\nStatus: done\n",
            "# Plan\n\nStatus: done (main)\n",
            "# Plan\n\nStatus: paused\n",
            "# Plan\n",
        ] {
            assert!(!has_status(text), "{text:?}");
        }
    }

    #[test]
    fn only_plans_directly_in_the_plans_directory_are_checked() {
        assert!(is_plan(Utf8Path::new(
            "docs/superpowers/plans/2026-12-02-m1.md"
        )));
        assert!(!is_plan(Utf8Path::new("docs/superpowers/plans/notes/a.md")));
        assert!(!is_plan(Utf8Path::new("docs/superpowers/specs/a.md")));
        assert!(!is_plan(Utf8Path::new("docs/superpowers/plans/a.txt")));
    }
}
