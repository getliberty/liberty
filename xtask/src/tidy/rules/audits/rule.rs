//! `audit-row-id`: every audit document uses one
//! row schema ([`COLUMNS`]) with a typed severity and status, ids of the
//! `<area>/<slug>` scheme (or a frozen legacy id) unique across all audit
//! docs, and no hand-typed counts. Two branches that added the same id fail
//! here after their merge.

use std::collections::HashMap;

use camino::{Utf8Path, Utf8PathBuf};

use super::legacy::is_legacy;
use super::table::{AUDIT_DIR, AuditRow, COLUMNS, Severity, is_audit_doc, is_slug_id, tables};
use crate::tidy::model::Model;
use crate::tidy::rules::{Reach, TidyRule};
use crate::tidy::{Finding, Rule};

/// `audit-row-id`.
pub(crate) struct AuditRows;

impl TidyRule for AuditRows {
    fn id(&self) -> &'static str {
        "audit-row-id"
    }

    fn description(&self) -> &'static str {
        "audit rows: one schema, a typed status, unique `<area>/<slug>` ids, no hand-typed counts"
    }

    fn reach(&self) -> Reach {
        // Uniqueness spans every audit doc.
        Reach::Workspace
    }

    fn check(&self, model: &Model) -> anyhow::Result<Vec<Finding>> {
        let mut findings = Vec::new();
        let mut seen: HashMap<String, (Utf8PathBuf, u32)> = HashMap::new();
        for entry in model.files.entries(AUDIT_DIR.into())? {
            if entry.is_dir || !is_audit_doc(&entry.name) {
                continue;
            }
            let path = Utf8Path::new(AUDIT_DIR).join(&entry.name);
            let text = model.files.required(&path)?;
            check_doc(&path, &text, &mut seen, &mut findings);
        }
        Ok(findings)
    }
}

fn at(path: &Utf8Path, line: u32, rule: Rule, message: String) -> Finding {
    let mut finding = Finding::error(path, rule, message);
    finding.line = Some(line);
    finding
}

fn check_doc(
    path: &Utf8Path,
    text: &str,
    seen: &mut HashMap<String, (Utf8PathBuf, u32)>,
    findings: &mut Vec<Finding>,
) {
    for (line, content) in (1u32..).zip(text.lines()) {
        if content.trim_start().starts_with("Counts:") {
            findings.push(at(
                path,
                line,
                Rule::AuditRowFormat,
                "hand-typed counts drift from the rows; delete the line (the rows are the count)"
                    .to_owned(),
            ));
        }
    }
    let schema = format!("| {} |", COLUMNS.join(" | "));
    for table in tables(text) {
        if table.header != COLUMNS {
            findings.push(at(
                path,
                table.header_line,
                Rule::AuditRowFormat,
                format!("an audit table has the header `{schema}`; migrate this one (`cargo xtask new audit-row` adds rows)"),
            ));
            continue;
        }
        for row in &table.rows {
            check_row(path, row, findings);
            let Some(id) = row.id().map(str::to_owned) else {
                continue;
            };
            if let Some((first, first_line)) = seen.get(&id) {
                findings.push(at(
                    path,
                    row.line,
                    Rule::AuditRowId,
                    format!("`{id}` is defined in {first}:{first_line} and here; rename one or merge the rows"),
                ));
            } else {
                seen.insert(id, (path.to_owned(), row.line));
            }
        }
    }
}

fn check_row(path: &Utf8Path, row: &AuditRow, findings: &mut Vec<Finding>) {
    let mut push = |rule, message: String| findings.push(at(path, row.line, rule, message));
    if row.cells.len() != COLUMNS.len() {
        push(
            Rule::AuditRowFormat,
            format!(
                "{} cells, the schema has {} (escape a `|` inside a cell as `\\|`)",
                row.cells.len(),
                COLUMNS.len()
            ),
        );
        return;
    }
    // A row with all the schema's cells has an id.
    let Some(id) = row.id() else { return };
    if !is_slug_id(id) && !is_legacy(id) {
        push(
            Rule::AuditRowId,
            format!(
                "`{id}` is no `<area>/<slug>` id (`[a-z0-9]` words, 2 to 4 in the slug, e.g. `agentic/kill-scope`); `cargo xtask new audit-row` makes one"
            ),
        );
    }
    if let Err(unknown) = row.cells[1].parse::<Severity>() {
        push(Rule::AuditRowFormat, unknown.to_string());
    }
    if let Err(problem) = check_status(&row.cells[2]) {
        push(Rule::AuditRowFormat, problem);
    }
    for (column, cell) in COLUMNS.iter().zip(&row.cells).skip(3) {
        if cell.is_empty() {
            push(
                Rule::AuditRowFormat,
                format!("the `{column}` cell is empty"),
            );
        }
    }
}

/// `open` (confirmed against the code), `unverified` (recorded, not yet
/// checked against today's code), `done <sha>[, <sha>…]` or
/// `wontfix <reason>`. A status comes from evidence: a row nobody checked is
/// `unverified`, never `open`.
fn check_status(status: &str) -> Result<(), String> {
    let usage = "status is `open`, `unverified`, `done <sha>[, <sha>]` or `wontfix <reason>`";
    if status == "open" || status == "unverified" {
        return Ok(());
    }
    if let Some(shas) = status.strip_prefix("done ") {
        let is_sha = |sha: &str| {
            (7..=40).contains(&sha.len())
                && sha
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        };
        return if shas.split(", ").all(is_sha) {
            Ok(())
        } else {
            Err(format!(
                "`{status}`: {usage}, with each sha 7 to 40 lowercase hex digits"
            ))
        };
    }
    match status.strip_prefix("wontfix ") {
        Some(reason) if !reason.trim().is_empty() => Ok(()),
        _ => Err(format!("`{status}`: {usage}")),
    }
}

#[cfg(test)]
mod tests {
    use super::AuditRows;
    use crate::tidy::Rule;
    use crate::tidy::rules::fixture::findings;

    const HEAD: &str = "| Id | Sev | Status | Finding | Evidence | Fix | Owner | Effort | Added by |\n|---|---|---|---|---|---|---|---|---|\n";

    fn rules(files: &[(&str, &str)]) -> Vec<(Rule, u32)> {
        findings(&AuditRows, files)
            .into_iter()
            .map(|f| (f.rule, f.line.unwrap()))
            .collect()
    }

    #[test]
    fn schema_rows_with_slug_or_legacy_ids_pass() {
        let doc = format!(
            "{HEAD}| `agentic/kill-scope` | High | open | f | e | x | o | S | a |\n\
             | R2-3 | Med (latent) | done e0e68b1, 2a6b52a | f | e | x | o | M | a |\n\
             | SEC-2 | Low | wontfix the reference does the same | f | e | x | o | — | a |\n"
        );
        assert_eq!(rules(&[("docs/research/a-audit.md", &doc)]), []);
    }

    #[test]
    fn a_duplicate_id_across_docs_fails_at_the_second() {
        let row = "| `api/appstate-builders` | High | open | f | e | x | o | S | a |\n";
        let found = findings(
            &AuditRows,
            &[
                ("docs/research/a-audit.md", &format!("{HEAD}{row}")),
                ("docs/research/b-audit.md", &format!("\n{HEAD}{row}")),
            ],
        );
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].path, "docs/research/b-audit.md");
        assert!(
            found[0].message.contains("docs/research/a-audit.md:3"),
            "{}",
            found[0].message
        );
    }

    #[test]
    fn bad_ids_severities_statuses_and_shapes_fail() {
        let doc = format!(
            "Counts: **1 High**\n\n{HEAD}\
             | `R2-99` | High | open | f | e | x | o | S | a |\n\
             | `a/b-c` | Medium | open | f | e | x | o | S | a |\n\
             | `a/d-e` | Low | done soon | f | e | x | o | S | a |\n\
             | `a/f-g` | Low | open | f | e | x | o |\n\
             | `a/h-i` | Low | wontfix | f | e | | o | S | a |\n\n\
             | # | Sev |\n|---|---|\n| 1 | High |\n"
        );
        assert_eq!(
            rules(&[("docs/research/x-audit-1.md", &doc)]),
            [
                (Rule::AuditRowFormat, 1),
                (Rule::AuditRowId, 5),
                (Rule::AuditRowFormat, 6),
                (Rule::AuditRowFormat, 7),
                (Rule::AuditRowFormat, 8),
                (Rule::AuditRowFormat, 9),
                (Rule::AuditRowFormat, 9),
                (Rule::AuditRowFormat, 11),
            ]
        );
    }

    #[test]
    fn docs_that_are_no_audits_are_not_read() {
        let doc = format!("{HEAD}| nonsense | x | y | f | e | x | o | S | a |\n");
        assert_eq!(rules(&[("docs/research/structure-playbook.md", &doc)]), []);
    }
}
