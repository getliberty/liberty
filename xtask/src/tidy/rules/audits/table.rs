//! The audit row schema and the parser of audit tables: the one reading of
//! audit documents that the `audit-row-id` rule and
//! `cargo xtask new audit-row` share.

use std::fmt;
use std::str::FromStr;

/// Where the audit docs live, relative to the workspace root.
pub(crate) const AUDIT_DIR: &str = "docs/research";

/// The columns of every audit table, in order. `Added by` is the audit or
/// the task review that found the row (its provenance).
pub(crate) const COLUMNS: [&str; 9] = [
    "Id", "Sev", "Status", "Finding", "Evidence", "Fix", "Owner", "Effort", "Added by",
];

/// Severities, highest first; a row may add [`LATENT`].
const SEVERITIES: [&str; 4] = ["Critical", "High", "Med", "Low"];

/// The suffix of a severity whose finding has no effect yet.
const LATENT: &str = " (latent)";

/// A row's `Sev` cell: one of [`SEVERITIES`], perhaps latent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Severity {
    /// The index into [`SEVERITIES`] (0 is the highest).
    level: usize,
    latent: bool,
}

/// A `Sev` cell that names no severity.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct UnknownSeverity(String);

impl fmt::Display for UnknownSeverity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "severity `{}` is none of {} (optionally `{LATENT}`)",
            self.0,
            SEVERITIES.join(", ")
        )
    }
}

impl std::error::Error for UnknownSeverity {}

impl FromStr for Severity {
    type Err = UnknownSeverity;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let (base, latent) = match text.strip_suffix(LATENT) {
            Some(base) => (base, true),
            None => (text, false),
        };
        let level = SEVERITIES
            .iter()
            .position(|name| *name == base)
            .ok_or_else(|| UnknownSeverity(text.to_owned()))?;
        Ok(Self { level, latent })
    }
}

impl fmt::Display for Severity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(SEVERITIES[self.level])?;
        if self.latent {
            f.write_str(LATENT)?;
        }
        Ok(())
    }
}

/// Is `name` (a file name in [`AUDIT_DIR`]) an audit doc?
pub(crate) fn is_audit_doc(name: &str) -> bool {
    name.contains("audit") && camino::Utf8Path::new(name).extension() == Some("md")
}

/// A table whose first header cell is `Id` (the schema) or `#` (the
/// numbered format the schema replaced).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AuditTable {
    /// 1-based line of the header row.
    pub(crate) header_line: u32,
    pub(crate) header: Vec<String>,
    pub(crate) rows: Vec<AuditRow>,
    /// 1-based line of the table's last row (the delimiter row when empty).
    pub(crate) last_line: u32,
}

/// One body row of an audit table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AuditRow {
    pub(crate) line: u32,
    pub(crate) cells: Vec<String>,
}

impl AuditRow {
    /// The row's id: the first cell without code backticks; `None` for a
    /// row without cells.
    pub(crate) fn id(&self) -> Option<&str> {
        self.cells.first().map(|cell| cell.trim_matches('`'))
    }
}

/// The audit tables of a markdown text.
pub(crate) fn tables(text: &str) -> Vec<AuditTable> {
    let mut tables = Vec::new();
    let mut current: Option<AuditTable> = None;
    let mut in_table = false;
    for (n, line) in (1u32..).zip(text.lines()) {
        if !line.starts_with('|') {
            in_table = false;
            tables.extend(current.take());
            continue;
        }
        if !in_table {
            in_table = true;
            let header = cells(line);
            if matches!(header.first().map(String::as_str), Some("Id" | "#")) {
                current = Some(AuditTable {
                    header_line: n,
                    header,
                    rows: Vec::new(),
                    last_line: n,
                });
            }
            continue;
        }
        let Some(table) = current.as_mut() else {
            continue;
        };
        table.last_line = n;
        let row = cells(line);
        if !is_delimiter(&row) {
            table.rows.push(AuditRow {
                line: n,
                cells: row,
            });
        }
    }
    tables.extend(current);
    tables
}

/// The cells of a table line: split on `|` that is not escaped (`\|`).
pub(crate) fn cells(line: &str) -> Vec<String> {
    let mut cells = Vec::new();
    let mut cell = String::new();
    let mut chars = line.trim().chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' if chars.peek() == Some(&'|') => {
                cell.push('\\');
                cell.extend(chars.next());
            }
            '|' => cells.push(std::mem::take(&mut cell)),
            c => cell.push(c),
        }
    }
    cells.push(cell);
    // The text before the first and after the last pipe is not a cell.
    let inner = cells.len().saturating_sub(1);
    cells
        .into_iter()
        .take(inner)
        .skip(1)
        .map(|cell| cell.trim().to_owned())
        .collect()
}

fn is_delimiter(cells: &[String]) -> bool {
    cells
        .iter()
        .all(|cell| !cell.is_empty() && cell.chars().all(|c| matches!(c, '-' | ':' | ' ')))
}

/// A row id of the `<area>/<slug>` scheme: `<area>` one word, `<slug>` 2 to
/// 4 words, all `[a-z0-9]`, joined by `-`.
pub(crate) fn is_slug_id(id: &str) -> bool {
    let word = |w: &str| {
        !w.is_empty()
            && w.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
    };
    let Some((area, slug)) = id.split_once('/') else {
        return false;
    };
    let words: Vec<&str> = slug.split('-').collect();
    word(area) && (2..=4).contains(&words.len()) && words.iter().all(|w| word(w))
}

#[cfg(test)]
mod tests {
    use super::{Severity, cells, is_slug_id, tables};

    #[test]
    fn a_severity_is_a_level_perhaps_latent() {
        for good in ["Critical", "High", "Med", "Low", "High (latent)"] {
            let sev: Severity = good.parse().unwrap();
            assert_eq!(sev.to_string(), good);
        }
        for bad in ["high", "Medium", "Low(latent)", " (latent)", ""] {
            let error = bad.parse::<Severity>().unwrap_err().to_string();
            assert!(
                error.contains("none of Critical, High, Med, Low"),
                "{error}"
            );
        }
    }

    #[test]
    fn cells_split_on_unescaped_pipes_only() {
        assert_eq!(cells("| a | b \\| c | `d` |"), ["a", "b \\| c", "`d`"]);
    }

    #[test]
    fn only_id_and_numbered_tables_are_audit_tables() {
        let text = "intro\n\n| Id | Sev |\n|---|---|\n| `a/b-c` | High |\n| `a/d-e` | Low |\n\n\
                    | Name | Value |\n|---|---|\n| x | y |\n\n| # | Sev |\n|---|---|\n| 1 | Med |\n";
        let found = tables(text);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].header_line, 3);
        assert_eq!(found[0].last_line, 6);
        assert_eq!(found[0].rows[1].id(), Some("a/d-e"));
        assert_eq!(found[1].header[0], "#");
        assert_eq!(found[1].rows[0].line, 14);
    }

    #[test]
    fn slug_ids_have_an_area_and_two_to_four_words() {
        for good in [
            "agentic/kill-scope",
            "groq/two-value-models",
            "image/avif-above-1mpx",
            "a/b-c-d-e",
        ] {
            assert!(is_slug_id(good), "{good}");
        }
        for bad in [
            "kill-scope",
            "agentic/kill",
            "Agentic/kill-scope",
            "a/b-c-d-e-f",
            "a/b--c",
            "a/b_c-d",
            "R2-1",
        ] {
            assert!(!is_slug_id(bad), "{bad}");
        }
    }
}
