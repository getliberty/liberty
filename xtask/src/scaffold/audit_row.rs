//! `new audit-row --doc <file> --area <area> --sev <sev> "<title>"`: a row
//! skeleton at the end of the doc's last audit table, with an
//! `<area>/<slug>` id (the title, slugified) that no audit doc uses yet.

use std::io::Write as _;

use anyhow::Context as _;
use camino::{Utf8Path, Utf8PathBuf};

use crate::tidy::{
    AUDIT_COLUMNS, AUDIT_DIR, AuditSeverity, audit_tables, is_audit_doc, is_slug_id,
};

/// Adds the row and returns its id.
pub(super) fn new_audit_row(
    root: &Utf8Path,
    doc: &str,
    area: &str,
    sev: &str,
    title: &str,
) -> anyhow::Result<String> {
    let id = format!("{area}/{}", slug(title));
    anyhow::ensure!(
        is_slug_id(&id),
        "`{id}` is no `<area>/<slug>` id: the area is one `[a-z0-9]` word and the title gives 2 to 4 words, \
         e.g. --area agentic \"kill scope\""
    );
    let sev: AuditSeverity = sev.parse().context("--sev")?;
    let dir = root.join(AUDIT_DIR);
    let name = Utf8Path::new(doc)
        .file_name()
        .with_context(|| format!("--doc `{doc}` names no file"))?;
    anyhow::ensure!(
        is_audit_doc(name),
        "--doc `{doc}` is no audit doc (`{AUDIT_DIR}/*audit*.md`)"
    );
    if let Some((other, line)) = defined_in(&dir, &id)? {
        anyhow::bail!(
            "`{id}` is already defined in {other}:{line}; reuse that row or pick another title"
        );
    }
    let path = dir.join(name);
    let text = std::fs::read_to_string(&path).with_context(|| format!("reading {path}"))?;
    let table = audit_tables(&text)
        .into_iter()
        .rev()
        .find(|table| table.header == AUDIT_COLUMNS)
        .with_context(|| {
            format!(
                "{path} has no audit table; add one with the header `| {} |`",
                AUDIT_COLUMNS.join(" | ")
            )
        })?;
    let row = format!(
        "| `{id}` | {sev} | open | FIXME(scaffold): {title} | FIXME(scaffold): file:line | FIXME(scaffold): the fix and its one home | FIXME(scaffold): owner task | FIXME(scaffold): S, M or L | FIXME(scaffold): the audit or task review that found it |"
    );
    let mut lines: Vec<&str> = text.lines().collect();
    let at = usize::try_from(table.last_line)?;
    lines.insert(at, &row);
    let mut out = lines.join("\n");
    out.push('\n');
    std::fs::write(&path, out).with_context(|| format!("writing {path}"))?;
    writeln!(std::io::stdout().lock(), "{id}").context("writing to stdout")?;
    Ok(id)
}

/// `title` as kebab-case words.
fn slug(title: &str) -> String {
    title
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_ascii_lowercase)
        .collect::<Vec<_>>()
        .join("-")
}

/// Where an audit doc in `dir` defines `id`.
fn defined_in(dir: &Utf8Path, id: &str) -> anyhow::Result<Option<(Utf8PathBuf, u32)>> {
    for entry in dir
        .read_dir_utf8()
        .with_context(|| format!("listing {dir}"))?
    {
        let entry = entry.with_context(|| format!("listing {dir}"))?;
        if !is_audit_doc(entry.file_name()) {
            continue;
        }
        let path = entry.into_path();
        let text = std::fs::read_to_string(&path).with_context(|| format!("reading {path}"))?;
        for table in audit_tables(&text) {
            if let Some(row) = table.rows.iter().find(|row| row.id() == Some(id)) {
                return Ok(Some((path, row.line)));
            }
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use camino::Utf8Path;

    use super::{new_audit_row, slug};

    const DOC: &str = "# X audit\n\n| Id | Sev | Status | Finding | Evidence | Fix | Owner | Effort | Added by |\n|---|---|---|---|---|---|---|---|---|\n| `a/b-c` | Low | open | f | e | x | o | S | a |\n\nAfter the table.\n";

    #[test]
    fn titles_slugify_to_kebab_words() {
        assert_eq!(slug("Kill scope!"), "kill-scope");
        assert_eq!(slug("  the `ready` gate  "), "the-ready-gate");
    }

    #[test]
    fn a_row_is_added_at_the_end_of_the_last_table_and_ids_stay_unique() {
        let dir = tempfile::tempdir().unwrap();
        let root = Utf8Path::from_path(dir.path()).unwrap();
        std::fs::create_dir_all(root.join("docs/research")).unwrap();
        std::fs::write(root.join("docs/research/x-audit-2026.md"), DOC).unwrap();
        let id = new_audit_row(root, "x-audit-2026.md", "xtask", "Med", "Kill scope").unwrap();
        assert_eq!(id, "xtask/kill-scope");
        let text = std::fs::read_to_string(root.join("docs/research/x-audit-2026.md")).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert!(
            lines[5].starts_with("| `xtask/kill-scope` | Med | open |"),
            "{text}"
        );
        assert_eq!(lines[7], "After the table.");

        let again = new_audit_row(root, "x-audit-2026.md", "xtask", "Med", "kill scope");
        assert!(again.unwrap_err().to_string().contains("already defined"));
        let used = new_audit_row(root, "x-audit-2026.md", "a", "Low", "b c");
        assert!(used.unwrap_err().to_string().contains("x-audit-2026.md:5"));
        for (area, sev, title) in [
            ("xtask", "Med", "one"),
            ("xtask", "Medium", "two words"),
            ("Bad", "Low", "two words"),
        ] {
            assert!(
                new_audit_row(root, "x-audit-2026.md", area, sev, title).is_err(),
                "{area} {sev} {title}"
            );
        }
    }
}
