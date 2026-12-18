//! `table-of-contents`: `mod.rs` and a crate's `src/lib.rs` hold only
//! `mod` declarations, `use`s, attributes and comments; and no `pub use …*`
//! outside `prelude.rs`/`prelude/mod.rs`. Read from the AST: every item at
//! any depth, whatever its layout.

use proc_macro2::Span;
use quote::ToTokens as _;
use syn::visit::Visit;

use crate::tidy::model::{Model, RustFile};
use crate::tidy::rules::TidyRule;
use crate::tidy::{Finding, Rule};

/// `table-of-contents`.
pub(crate) struct TableOfContents;

impl TidyRule for TableOfContents {
    fn id(&self) -> &'static str {
        "table-of-contents"
    }

    fn description(&self) -> &'static str {
        "mod.rs and lib.rs are tables of contents; glob re-exports only in a prelude"
    }

    fn check(&self, model: &Model) -> anyhow::Result<Vec<Finding>> {
        let mut findings = Vec::new();
        for file in &model.rust {
            let Ok(ast) = &file.ast else {
                // Reported by `rust-parse`.
                continue;
            };
            check_file(file, ast, &mut findings);
        }
        findings.sort();
        Ok(findings)
    }
}

fn check_file(file: &RustFile, ast: &syn::File, findings: &mut Vec<Finding>) {
    let path = &file.path;
    let is_mod_rs = path.file_name() == Some("mod.rs");
    let toc_rule = if is_mod_rs {
        Some(Rule::ModRsContent)
    } else if path.ends_with("src/lib.rs") {
        Some(Rule::LibRsContent)
    } else {
        None
    };
    let line = |span: Span| file.index.line_of(span.byte_range().start);
    if let Some(rule) = toc_rule {
        for item in &ast.items {
            if !matches!(item, syn::Item::Mod(_) | syn::Item::Use(_)) {
                findings.push(
                    Finding::error(
                        path,
                        rule,
                        "a table of contents holds only `//!` docs, `mod`, named `use`, attributes and comments; move this into a named module",
                    )
                    .at_line(line(after_attributes(item))),
                );
            }
        }
    }
    let is_prelude = path.file_name() == Some("prelude.rs")
        || (is_mod_rs && path.parent().and_then(camino::Utf8Path::file_name) == Some("prelude"));
    if !is_prelude {
        let mut globs = Globs(Vec::new());
        globs.visit_file(ast);
        for at in globs.0 {
            findings.push(
                Finding::error(
                    path,
                    Rule::GlobReexport,
                    "re-export items by name; globs are for prelude.rs or prelude/mod.rs only",
                )
                .at_line(line(at)),
            );
        }
    }
}

/// The span of the first token of `item` after its attributes.
fn after_attributes(item: &syn::Item) -> Span {
    let trees: Vec<proc_macro2::TokenTree> = item.to_token_stream().into_iter().collect();
    let mut at = 0;
    while matches!(trees.get(at), Some(proc_macro2::TokenTree::Punct(p)) if p.as_char() == '#') {
        at += 1;
        if matches!(trees.get(at), Some(proc_macro2::TokenTree::Punct(p)) if p.as_char() == '!') {
            at += 1;
        }
        at += 1;
    }
    trees
        .get(at)
        .or(trees.first())
        .map_or_else(Span::call_site, proc_macro2::TokenTree::span)
}

/// The spans of every public `use` with a glob.
struct Globs(Vec<Span>);

impl<'ast> Visit<'ast> for Globs {
    fn visit_item_use(&mut self, item: &'ast syn::ItemUse) {
        let start = match &item.vis {
            syn::Visibility::Public(token) => token.span,
            syn::Visibility::Restricted(restricted) => restricted.pub_token.span,
            syn::Visibility::Inherited => return,
        };
        if has_glob(&item.tree) {
            self.0.push(start);
        }
    }
}

fn has_glob(tree: &syn::UseTree) -> bool {
    match tree {
        syn::UseTree::Glob(_) => true,
        syn::UseTree::Path(path) => has_glob(&path.tree),
        syn::UseTree::Group(group) => group.items.iter().any(has_glob),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::super::Attributes;
    use super::TableOfContents;
    use crate::tidy::Rule;
    use crate::tidy::rules::fixture;

    /// Where a file of each kind lives.
    #[derive(Clone, Copy)]
    struct FileKind(&'static str);
    const PLAIN: FileKind = FileKind("crates/a/src/x.rs");
    const MOD_RS: FileKind = FileKind("crates/a/src/x/mod.rs");
    const LIB_RS: FileKind = FileKind("crates/a/src/lib.rs");
    const PRELUDE: FileKind = FileKind("crates/a/src/prelude.rs");

    fn findings(text: &str, kind: FileKind) -> Vec<(Rule, Option<u32>)> {
        let mut found = fixture::findings(&TableOfContents, &[(kind.0, text)]);
        found.extend(fixture::findings(&Attributes, &[(kind.0, text)]));
        found.sort();
        found.into_iter().map(|e| (e.rule, e.line)).collect()
    }

    #[test]
    fn path_attribute_is_rejected() {
        let text = "#[path = \"other.rs\"]\nmod a;\n#[cfg(test)]\nmod pathfinder;\n";
        assert_eq!(findings(text, PLAIN), vec![(Rule::PathAttribute, Some(1))]);
    }

    #[test]
    fn ignore_needs_a_requires_reason() {
        let text = "#[ignore]\nfn a() {}\n#[ignore = \"slow\"]\nfn b() {}\n#[ignore = \"requires: postgres\"]\nfn c() {}\n";
        assert_eq!(
            findings(text, PLAIN),
            vec![(Rule::IgnoredTest, Some(1)), (Rule::IgnoredTest, Some(3))]
        );
    }

    #[test]
    fn expect_naming_an_allow_lint_is_fine() {
        let text = "#[expect(clippy::allow_attributes, reason = \"x\")]\nconst A: u8 = 1;\n";
        assert_eq!(findings(text, PLAIN), vec![]);
    }

    #[test]
    fn glob_reexport_is_rejected_even_across_lines() {
        let text = "pub use a::*;\npub(crate) use b::{\n    c,\n    d::*,\n};\nuse e::*;\n";
        assert_eq!(
            findings(text, PLAIN),
            vec![(Rule::GlobReexport, Some(1)), (Rule::GlobReexport, Some(2))]
        );
        assert_eq!(findings(text, PRELUDE), vec![]);
    }

    #[test]
    fn mod_rs_allows_only_table_of_contents_lines() {
        let toc = "//! Docs.\n\nmod a;\n#[cfg(test)]\nmod b;\npub(crate) mod c;\npub use a::{\n    One,\n    Two,\n};\nuse b::Three;\n";
        assert_eq!(findings(toc, MOD_RS), vec![]);

        let logic = "mod a;\nconst X: u8 = 1;\nimpl a::T {}\npub fn run() {}\n";
        assert_eq!(
            findings(logic, MOD_RS),
            vec![
                (Rule::ModRsContent, Some(2)),
                (Rule::ModRsContent, Some(3)),
                (Rule::ModRsContent, Some(4)),
            ]
        );
    }

    #[test]
    fn lib_rs_is_a_table_of_contents_too() {
        let toc = "//! Crate docs.\n\nmod a;\npub use a::{One, Two};\n";
        assert_eq!(findings(toc, LIB_RS), vec![]);

        let logic = "mod a;\npub fn run() {}\n";
        assert_eq!(findings(logic, LIB_RS), vec![(Rule::LibRsContent, Some(2))]);
    }
}
