//! `tests-module-cfg`: every `mod tests` (inline or file, at any depth) is
//! gated by `#[cfg(test)]`. The other rules skip `tests.rs` files and `tests/`
//! directories as test code; this rule makes that skip safe, together with
//! `include-macro`: no `include!(...)` in the code roots, which could pull a
//! skipped file into product code (`#[path]` is banned by the layout rules).

use syn::visit::Visit;

use crate::tidy::model::{Model, RustFile, has_cfg_test};
use crate::tidy::rules::TidyRule;
use crate::tidy::{Finding, Rule};

/// `tests-module-cfg` and `include-macro`.
pub(crate) struct TestsCfg;

impl TidyRule for TestsCfg {
    fn id(&self) -> &'static str {
        "tests-module-cfg"
    }

    fn description(&self) -> &'static str {
        "every `mod tests` is `#[cfg(test)]`, and no `include!` pulls skipped test code into the code roots"
    }

    fn check(&self, model: &Model) -> anyhow::Result<Vec<Finding>> {
        let mut findings = Vec::new();
        for file in model
            .rust
            .iter()
            .filter(|f| f.root != crate::tidy::model::CodeRoot::Other)
        {
            if let Ok(ast) = &file.ast {
                let mut modules = TestsModules {
                    file,
                    findings: &mut findings,
                };
                modules.visit_file(ast);
            }
            for (at, tok) in file.tokens.toks.iter().enumerate() {
                if file.is_macro_call(at, "include") {
                    findings.push(
                        Finding::error(
                            &file.path,
                            Rule::IncludeMacro,
                            "`include!` can pull skipped test code into product code; declare a module with `mod` instead",
                        )
                        .at_line(tok.line),
                    );
                }
            }
        }
        findings.sort();
        Ok(findings)
    }
}

struct TestsModules<'a> {
    file: &'a RustFile,
    findings: &'a mut Vec<Finding>,
}

impl<'ast> Visit<'ast> for TestsModules<'_> {
    fn visit_item_mod(&mut self, module: &'ast syn::ItemMod) {
        if module.ident == "tests" && !has_cfg_test(&module.attrs) {
            let line = self
                .file
                .index
                .line_of(module.mod_token.span.byte_range().start);
            self.findings.push(
                Finding::error(
                    &self.file.path,
                    Rule::TestsModuleCfg,
                    "a `tests` module must be gated by `#[cfg(test)]`; add it (tidy treats `tests` modules as test code)",
                )
                .at_line(line),
            );
        }
        syn::visit::visit_item_mod(self, module);
    }
}

#[cfg(test)]
mod tests {
    use super::TestsCfg;
    use crate::tidy::Rule;
    use crate::tidy::rules::fixture;

    fn found(text: &str) -> Vec<(Rule, Option<u32>)> {
        fixture::findings(&TestsCfg, &[("crates/a/src/lib.rs", text)])
            .iter()
            .map(|f| (f.rule, f.line))
            .collect()
    }

    #[test]
    fn tests_modules_must_be_cfg_test() {
        let text = "#[cfg(test)]\nmod tests;\nmod tests {\n}\npub(crate) mod tests;\nmod testsuite;\nfn a() {\n    mod tests {}\n}\n";
        let lines: Vec<_> = found(text).into_iter().map(|(_, line)| line).collect();
        assert_eq!(lines, [Some(3), Some(5), Some(8)]);
    }

    #[test]
    fn include_cannot_pull_in_skipped_test_code() {
        let text = "include!(\"tests.rs\");\nfn a() { std::include!(concat!(\"x\", \".rs\")) }\nconst C: &str = include_str!(\"c.txt\");\nconst D: &[u8] = include_bytes!(\"d.bin\");\n// include!(\"doc\")\nconst E: &str = \"include!(\";\nconst F: &str = r#\"\"#; include!(\"y.rs\");\n";
        assert_eq!(
            found(text),
            [
                (Rule::IncludeMacro, Some(1)),
                (Rule::IncludeMacro, Some(2)),
                (Rule::IncludeMacro, Some(7))
            ]
        );
    }
}
