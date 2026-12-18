//! `fn-length`: a function over 60 lines, from its signature to its closing
//! brace, in product and tooling code outside `#[cfg(test)]` items. A long
//! function that is the right shape (a dispatch `match`, a port of a
//! reference algorithm) carries a `// tidy: long-fn <reason>` line directly
//! above it (above its attributes and docs); each marker is itself a
//! `long-fn-ok` error counted in the shrink-only baseline (like `// error-ok:`),
//! so a new one needs the owner. Every other one is a ratcheted
//! error: each counts its lines in the baseline, so a listed file's long
//! functions may shrink but never grow, and a new one needs a split or a
//! reason.

use syn::spanned::Spanned as _;
use syn::visit::Visit;

use crate::tidy::model::{Model, RustFile, has_cfg_test};
use crate::tidy::rules::TidyRule;
use crate::tidy::{Finding, Rule};

const MAX_LINES: usize = 60;
const MARKER: &str = "// tidy: long-fn";

/// `fn-length`.
pub(crate) struct FnLength;

impl TidyRule for FnLength {
    fn id(&self) -> &'static str {
        "fn-length"
    }

    fn description(&self) -> &'static str {
        "functions stay <= 60 lines; a long one needs `// tidy: long-fn <reason>` or a baseline entry that never grows"
    }

    fn check(&self, model: &Model) -> anyhow::Result<Vec<Finding>> {
        Ok(model.code_files().flat_map(long_functions).collect())
    }
}

fn long_functions(file: &RustFile) -> Vec<Finding> {
    let Ok(ast) = &file.ast else {
        return Vec::new();
    };
    let mut found = Found {
        file,
        findings: Vec::new(),
    };
    found.visit_file(ast);
    found.findings
}

struct Found<'a> {
    file: &'a RustFile,
    findings: Vec<Finding>,
}

impl Found<'_> {
    /// Checks one function: its `attrs`, its signature's `fn` token and body.
    /// Whether it is reported as too long (its body is then not searched: a
    /// long function nested in it is part of its length).
    fn check(&mut self, attrs: &[syn::Attribute], sig: &syn::Signature, body: &syn::Block) -> bool {
        let start = sig.fn_token.span.byte_range().start;
        let end = body.span().byte_range().end;
        let len = self.file.text[start..end].lines().count();
        if len <= MAX_LINES {
            return false;
        }
        let first = attrs
            .first()
            .map_or(start, |a| a.pound_token.span.byte_range().start);
        let name = &sig.ident;
        if self.has_reason(first) {
            self.findings.push(
                Finding::error(
                    &self.file.path,
                    Rule::LongFnOk,
                    format!(
                        "`{name}` opts out of `fn-length` with `{MARKER}`; each opt-out is counted in the shrink-only baseline: split the function instead"
                    ),
                )
                .at_line(self.file.index.line_of(start)),
            );
            return false;
        }
        self.findings.push(
            Finding::error(
                &self.file.path,
                Rule::FnTooLong,
                format!(
                    "`{name}` is {len} lines (limit {MAX_LINES}); split it into named steps, or add `{MARKER} <reason>` above it when one match or a faithful port is the right shape (a baselined one may not grow)"
                ),
            )
            .at_line(self.file.index.line_of(start))
            .counting(len),
        );
        true
    }

    /// Whether the line above the item at byte `start` is a `long-fn` marker
    /// that gives a reason.
    fn has_reason(&self, start: usize) -> bool {
        let before = &self.file.text[..start];
        let line_start = before.rfind('\n').map_or(0, |i| i + 1);
        before[..line_start]
            .lines()
            .next_back()
            .and_then(|l| l.trim().strip_prefix(MARKER))
            .is_some_and(|reason| !reason.trim().is_empty())
    }
}

impl<'ast> Visit<'ast> for Found<'_> {
    fn visit_item_mod(&mut self, module: &'ast syn::ItemMod) {
        if !has_cfg_test(&module.attrs) {
            syn::visit::visit_item_mod(self, module);
        }
    }

    fn visit_item_impl(&mut self, item: &'ast syn::ItemImpl) {
        if !has_cfg_test(&item.attrs) {
            syn::visit::visit_item_impl(self, item);
        }
    }

    fn visit_item_fn(&mut self, item: &'ast syn::ItemFn) {
        if !has_cfg_test(&item.attrs) && !self.check(&item.attrs, &item.sig, &item.block) {
            syn::visit::visit_item_fn(self, item);
        }
    }

    fn visit_impl_item_fn(&mut self, item: &'ast syn::ImplItemFn) {
        if !has_cfg_test(&item.attrs) && !self.check(&item.attrs, &item.sig, &item.block) {
            syn::visit::visit_impl_item_fn(self, item);
        }
    }

    fn visit_trait_item_fn(&mut self, item: &'ast syn::TraitItemFn) {
        let reported = match &item.default {
            Some(body) if !has_cfg_test(&item.attrs) => self.check(&item.attrs, &item.sig, body),
            _ => false,
        };
        if !reported {
            syn::visit::visit_trait_item_fn(self, item);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::FnLength;
    use crate::tidy::Rule;
    use crate::tidy::rules::{TidyRule, fixture};

    fn function(name: &str, body_lines: usize) -> String {
        format!(
            "fn {name}() {{\n{}}}\n",
            "    let _a = 1;\n".repeat(body_lines)
        )
    }

    fn found(path: &str, text: &str) -> Vec<(Rule, Option<u32>, usize)> {
        let (_dir, model) = fixture::workspace(&[(path, text)]);
        FnLength
            .check(&model)
            .unwrap()
            .iter()
            .map(|f| {
                assert!(f.is_error());
                (f.rule, f.line, f.units)
            })
            .collect()
    }

    #[test]
    fn a_function_over_60_lines_is_a_ratcheted_error_counting_its_lines() {
        let path = "crates/a/src/x.rs";
        assert_eq!(found(path, &function("ok", 58)), vec![]);
        assert_eq!(
            found(path, &function("long", 59)),
            vec![(Rule::FnTooLong, Some(1), 61)]
        );
    }

    #[test]
    fn a_marker_with_a_reason_exempts_the_item_but_is_counted_as_long_fn_ok() {
        let path = "crates/a/src/x.rs";
        let long = function("long", 70);
        let with = |marker: &str| format!("{marker}\n#[allow(dead_code)]\n{long}");
        let (_dir, model) =
            fixture::workspace(&[(path, &with("// tidy: long-fn one dispatch match"))]);
        let exempt = FnLength.check(&model).unwrap();
        assert_eq!(exempt.len(), 1);
        assert_eq!(exempt[0].rule, Rule::LongFnOk);
        assert!(exempt[0].is_error());
        assert_eq!(found(path, &with("// tidy: long-fn")).len(), 1);
        assert_eq!(found(path, &with("// unrelated")).len(), 1);
    }

    #[test]
    fn trait_defaults_count_and_a_nested_long_function_is_not_counted_twice() {
        let path = "crates/a/src/x.rs";
        let body = "    let _a = 1;\n".repeat(70);
        let default = format!("trait T {{\n    fn long(&self) {{\n{body}    }}\n}}\n");
        assert_eq!(found(path, &default).len(), 1);
        let inner = "        let _a = 1;\n".repeat(65);
        let nested = format!("fn outer() {{\n    fn inner() {{\n{inner}    }}\n{body}}}\n");
        let once = found(path, &nested);
        assert_eq!(once.len(), 1, "{once:?}");
        assert_eq!(once[0].2, 70 + 65 + 4);
    }

    #[test]
    fn methods_count_and_test_code_does_not() {
        let path = "crates/a/src/x.rs";
        let body = "    let _a = 1;\n".repeat(70);
        let method = format!("struct S;\nimpl S {{\n    fn long(&self) {{\n{body}    }}\n}}\n");
        assert_eq!(found(path, &method).len(), 1);
        let tests = format!("#[cfg(test)]\nmod tests {{\n    fn long() {{\n{body}    }}\n}}\n");
        assert_eq!(found(path, &tests), vec![]);
        assert_eq!(
            found("crates/a/tests/it/x.rs", &function("long", 70)),
            vec![]
        );
    }
}
