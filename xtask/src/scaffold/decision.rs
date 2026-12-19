//! `new decision <slug>`: a dated decision record.
//! One file per decision, so parallel branches never edit the same file
//! (agentic/append-log-conflicts).

use std::io::Write as _;

use anyhow::Context as _;
use camino::{Utf8Path, Utf8PathBuf};

use super::file::{is_name, render};

const DECISION: &str = include_str!("templates/decision.md.tmpl");

/// The decisions' directory, relative to the workspace root.
pub(super) const DECISIONS_DIR: &str = "docs/decisions";

/// Creates the decision titled after `slug` (`use-object-store` → "use
/// object store") and returns its path; fails if that file exists.
pub(super) fn new_decision(root: &Utf8Path, slug: &str, date: &str) -> anyhow::Result<Utf8PathBuf> {
    anyhow::ensure!(
        is_name(slug, '-'),
        "slug `{slug}` must be kebab-case, e.g. `use-object-store`"
    );
    let dir = root.join(DECISIONS_DIR);
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {dir}"))?;
    let path = dir.join(format!("{date}-{slug}.md"));
    let title = slug.replace('-', " ");
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .with_context(|| {
            format!("creating {path}; if a decision of that name exists, pick another slug")
        })?;
    file.write_all(render(DECISION, &[("date", date), ("title", &title)]).as_bytes())
        .with_context(|| format!("writing {path}"))?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use camino::Utf8Path;

    use super::new_decision;

    #[test]
    fn each_decision_is_its_own_file_and_never_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let root = Utf8Path::from_path(dir.path()).unwrap();
        let path = new_decision(root, "use-object-store", "2026-12-04").unwrap();
        assert_eq!(
            path,
            root.join("docs/decisions/2026-12-04-use-object-store.md")
        );
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            text.starts_with("# 2026-12-04: use object store\n"),
            "{text}"
        );
        let again = new_decision(root, "use-object-store", "2026-12-04").unwrap_err();
        assert!(
            format!("{again:#}").contains("pick another slug"),
            "{again:#}"
        );
        new_decision(root, "other", "2026-12-04").unwrap();
    }
}
