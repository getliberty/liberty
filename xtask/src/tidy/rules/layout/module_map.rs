//! `module-map`: every `lib.rs`, `main.rs` and `mod.rs` that declares child
//! modules opens with a `//!` map naming each child, so nobody meets a
//! folder no one can explain. A map line is a `//!` bullet that starts with a
//! backticked name (`` - `model`: what it owns ``), with its indented
//! continuations; a name there is a backticked lowercase identifier (or
//! `` `model/` ``) directly followed by `:`, or by `, ` and the next name of
//! such a run, so one line may map several (`` - `dev`, `serve`: … ``,
//! `` …; `ready`: … ``). Each declared
//! file `mod` (besides `tests`) must be named, and each name must be a
//! declared `mod`.
//!
//! The [`ENFORCED`] list identifies the trees checked by this rule.

use std::collections::BTreeSet;

use camino::Utf8Path;

use crate::tidy::model::{Model, RustFile};
use crate::tidy::rules::TidyRule;
use crate::tidy::{Finding, Rule};

/// A tree where a missing or stale module map is an error.
struct Enforced {
    /// The tree, relative to the workspace root, ending in `/`.
    dir: &'static str,
    /// The task that wrote its maps and enforced it.
    by: &'static str,
}

/// The enforced trees. Add a row (never remove one) when a crate's maps are
/// written.
const ENFORCED: &[Enforced] = &[Enforced {
    dir: "xtask/src/",
    by: "W2-TIDY-MOVE",
}];

/// `module-map`.
pub(crate) struct ModuleMap;

impl TidyRule for ModuleMap {
    fn id(&self) -> &'static str {
        "module-map"
    }

    fn description(&self) -> &'static str {
        "lib.rs, main.rs and mod.rs name each child module in a `//!` map (enforced trees only)"
    }

    fn check(&self, model: &Model) -> anyhow::Result<Vec<Finding>> {
        let mut findings = Vec::new();
        for file in &model.rust {
            if let Some(tree) = enforced_tree(&file.path) {
                check_file(file, tree, &mut findings);
            }
        }
        findings.sort();
        Ok(findings)
    }
}

/// The [`ENFORCED`] tree holding `path`, when it is a table of contents.
fn enforced_tree(path: &Utf8Path) -> Option<&'static Enforced> {
    if !matches!(path.file_name(), Some("lib.rs" | "main.rs" | "mod.rs")) {
        return None;
    }
    ENFORCED
        .iter()
        .find(|tree| path.as_str().starts_with(tree.dir))
}

fn check_file(file: &RustFile, tree: &Enforced, findings: &mut Vec<Finding>) {
    let Ok(ast) = &file.ast else {
        // Reported by `rust-parse`.
        return;
    };
    let declared: Vec<(String, u32)> = ast
        .items
        .iter()
        .filter_map(|item| match item {
            syn::Item::Mod(m) if m.content.is_none() && m.ident != "tests" => Some((
                m.ident.to_string(),
                file.index.line_of(m.ident.span().byte_range().start),
            )),
            _ => None,
        })
        .collect();
    if declared.is_empty() {
        return;
    }
    let mapped = map_names(&inner_docs(ast));
    for (name, line) in &declared {
        if !mapped.contains(name) {
            findings.push(
                Finding::error(
                    &file.path,
                    Rule::ModuleMap,
                    format!(
                        "`mod {name}` is missing from the `//!` module map; add a line `//! - `{name}`: <what it owns>` ({} is enforced since {})",
                        tree.dir, tree.by
                    ),
                )
                .at_line(*line),
            );
        }
    }
    let names: BTreeSet<&str> = declared.iter().map(|(name, _)| name.as_str()).collect();
    for name in mapped.iter().filter(|name| !names.contains(name.as_str())) {
        findings.push(Finding::error(
            &file.path,
            Rule::ModuleMap,
            format!(
                "the `//!` module map names `{name}`, which this file does not declare as a `mod`; remove or rename the map line"
            ),
        ));
    }
}

/// The file's `//!` lines, in order.
fn inner_docs(ast: &syn::File) -> Vec<String> {
    ast.attrs
        .iter()
        .filter(|attr| {
            matches!(attr.style, syn::AttrStyle::Inner(_)) && attr.path().is_ident("doc")
        })
        .filter_map(|attr| match &attr.meta {
            syn::Meta::NameValue(syn::MetaNameValue {
                value:
                    syn::Expr::Lit(syn::ExprLit {
                        lit: syn::Lit::Str(text),
                        ..
                    }),
                ..
            }) => Some(text.value()),
            _ => None,
        })
        .flat_map(|text| text.lines().map(str::to_owned).collect::<Vec<_>>())
        .collect()
}

/// The names on the map lines (see the module docs).
fn map_names(docs: &[String]) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    let mut in_map = false;
    for line in docs {
        let line = line.strip_prefix(' ').unwrap_or(line);
        in_map = line.starts_with("- `") || (in_map && line.starts_with("  "));
        if !in_map {
            continue;
        }
        names.extend(line_names(line));
    }
    names
}

/// The names one map line maps: each run `` `a`, `b`: `` of backticked
/// module names joined by `, ` and closed by `:`.
fn line_names(line: &str) -> Vec<String> {
    let parts: Vec<&str> = line.split('`').collect();
    let mut names = Vec::new();
    let mut run = Vec::new();
    for (at, quoted) in parts.iter().enumerate().skip(1).step_by(2) {
        let name = quoted.strip_suffix('/').unwrap_or(quoted);
        let follows = parts.get(at + 1).copied();
        if !is_module_name(name) {
            run.clear();
            continue;
        }
        run.push(name.to_owned());
        match follows {
            Some(text) if text.starts_with(':') => names.append(&mut run),
            // `, ` directly followed by the next backticked name continues the run.
            Some(", ") => {}
            _ => run.clear(),
        }
    }
    names
}

fn is_module_name(text: &str) -> bool {
    text.starts_with(|c: char| c.is_ascii_lowercase() || c == '_')
        && text
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

#[cfg(test)]
mod tests {
    use super::ModuleMap;
    use crate::tidy::rules::fixture;

    const MOD_RS: &str = "xtask/src/x/mod.rs";

    fn messages(path: &str, text: &str) -> Vec<String> {
        fixture::findings(&ModuleMap, &[(path, text)])
            .into_iter()
            .map(|f| f.message)
            .collect()
    }

    #[test]
    fn a_complete_map_passes() {
        let text = "//! Things.\n//! - `a`: the a part;\n//!   `b/`: the b tree.\n\nmod a;\nmod b;\n#[cfg(test)]\nmod tests;\n";
        assert_eq!(messages(MOD_RS, text), Vec::<String>::new());
    }

    #[test]
    fn a_child_missing_from_the_map_fails() {
        let text = "//! Things.\n//! - `a`: the a part.\n\nmod a;\nmod b;\n";
        let found = messages(MOD_RS, text);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].contains("`mod b` is missing"), "{found:?}");
    }

    #[test]
    fn a_name_outside_the_map_lines_does_not_count() {
        let text = "//! Uses `a`: everywhere.\n//! - a rule on `a`, `b`: prose.\n\nmod a;\n";
        assert_eq!(messages(MOD_RS, text).len(), 1);
    }

    #[test]
    fn a_comma_list_without_a_colon_is_prose() {
        let text = "//! - `a`: tools\n//!   (`typos`, `sccache`) and `_x` → `_y`, as.\n\nmod a;\n";
        assert_eq!(messages(MOD_RS, text), Vec::<String>::new());
    }

    #[test]
    fn one_line_may_map_several_names() {
        let text = "//! - `a`, `b`: the pair; `c`: the third, see `d`.\n\nmod a;\nmod b;\nmod c;\n";
        assert_eq!(messages(MOD_RS, text), Vec::<String>::new());
    }

    #[test]
    fn a_mapped_name_that_is_not_declared_fails() {
        let text = "//! - `a`: the a part;\n//! - `gone`: removed.\n\nmod a;\n";
        let found = messages(MOD_RS, text);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].contains("names `gone`"), "{found:?}");
    }

    #[test]
    fn only_enforced_tables_of_contents_are_checked() {
        let bare = "mod a;\n";
        assert_eq!(messages("crates/liberty-x/src/lib.rs", bare).len(), 0);
        assert_eq!(messages("xtask/src/x/plain.rs", bare).len(), 0);
        assert_eq!(messages("xtask/src/lib.rs", bare).len(), 1);
        assert_eq!(messages("xtask/src/main.rs", bare).len(), 1);
    }
}
