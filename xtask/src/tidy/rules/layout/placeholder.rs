//! `placeholder`: a product or xtask `.rs` file with no items (only its
//! `//!` header and comments) is a stub that a parallel task created so
//! that tasks own disjoint files. Each one is an error that names its
//! `Owner: <task>`, counted per file in the shrink-only baseline: an owner
//! fills or deletes its stub, and no new stub lands without the owner
//! accepting the baseline growth. A stub without `Owner:` says so.
//! (Structure audit 2026-12-03, assets/placeholder-stubs.)

use crate::tidy::model::{CodeRoot, Model, RustFile};
use crate::tidy::rules::TidyRule;
use crate::tidy::{Finding, Rule};

/// The header field that names a stub's owner.
const OWNER: &str = "Owner:";

/// `placeholder`.
pub(crate) struct Placeholder;

impl TidyRule for Placeholder {
    fn id(&self) -> &'static str {
        "placeholder"
    }

    fn description(&self) -> &'static str {
        "a file with no items is a stub that names its `Owner:`; the set of stubs only shrinks (baseline)"
    }

    fn check(&self, model: &Model) -> anyhow::Result<Vec<Finding>> {
        let mut findings: Vec<Finding> = model.rust.iter().filter_map(check_file).collect();
        findings.sort();
        Ok(findings)
    }
}

fn check_file(file: &RustFile) -> Option<Finding> {
    if file.root == CodeRoot::Other || file.test_file {
        return None;
    }
    // A file that does not parse is reported by `rust-parse`.
    let ast = file.ast.as_ref().ok()?;
    if !ast.items.is_empty() {
        return None;
    }
    let owner = file.text.lines().find_map(|line| {
        let comment = line.trim_start().strip_prefix("//")?;
        let (_, owner) = comment.split_once(OWNER)?;
        Some(owner.trim()).filter(|owner| !owner.is_empty())
    });
    let message = match owner {
        Some(owner) => format!(
            "a stub with no items, owned by `{}`: that task fills it (or deletes it) and lowers this baseline entry; never add a stub",
            owner.split('.').next().unwrap_or(owner)
        ),
        None => format!(
            "a file with no items and no `{OWNER} <task>` in its header: add the items, or delete the file"
        ),
    };
    Some(Finding::error(&file.path, Rule::Placeholder, message))
}

#[cfg(test)]
mod tests {
    use super::Placeholder;
    use crate::tidy::rules::fixture;

    fn messages(path: &str, text: &str) -> Vec<String> {
        fixture::findings(&Placeholder, &[(path, text)])
            .into_iter()
            .map(|f| f.message)
            .collect()
    }

    #[test]
    fn a_stub_names_its_owner() {
        let stub = "//! Upload streaming.\n//!\n//! Owner: M4 Task A9. Created empty.\n";
        let found = messages("crates/liberty-x/src/upload.rs", stub);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].contains("owned by `M4 Task A9`"), "{found:?}");
    }

    #[test]
    fn a_stub_without_an_owner_says_so() {
        let found = messages("xtask/src/x.rs", "//! Nothing yet.\n// later\n");
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].contains("no `Owner: <task>`"), "{found:?}");
    }

    #[test]
    fn a_file_with_items_or_outside_the_code_roots_is_no_stub() {
        let none = Vec::<String>::new();
        assert_eq!(
            messages("crates/liberty-x/src/a.rs", "//! A.\n\nmod b;\n"),
            none
        );
        assert_eq!(
            messages("crates/liberty-x/src/a.rs", "//! A.\nconst A: u8 = 1;\n"),
            none
        );
        assert_eq!(messages("crates/liberty-x/tests/it/a.rs", "//! A.\n"), none);
        assert_eq!(
            messages("crates/liberty-x/src/a/tests.rs", "//! A.\n"),
            none
        );
    }
}
