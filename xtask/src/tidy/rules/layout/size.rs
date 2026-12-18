//! `file-size`: a file's size outside its test module: at most 400 lines, a
//! `mod.rs` at most 60. Above 300 lines is a ratcheted error: it counts its
//! lines in the baseline (`file-near-limit`), so a listed file may shrink
//! but never grow, and a new file stays at 300 or fewer. The test module is an inline,
//! private `mod tests` gated by `#[cfg(test)]` (and no `#[path]`), found on
//! the AST; a file that does not parse gets no exemption.

use crate::tidy::model::{Model, RustFile, has_cfg_test};
use crate::tidy::rules::TidyRule;
use crate::tidy::{Finding, Rule};

const MAX_LINES: usize = 400;
const WARN_LINES: usize = 300;
const MAX_MOD_RS_LINES: usize = 60;

/// `file-size`.
pub(crate) struct FileSize;

impl TidyRule for FileSize {
    fn id(&self) -> &'static str {
        "file-size"
    }

    fn description(&self) -> &'static str {
        "files stay small: <= 400 lines outside the test module, > 300 only baselined and never growing, mod.rs <= 60"
    }

    fn check(&self, model: &Model) -> anyhow::Result<Vec<Finding>> {
        Ok(model.rust.iter().filter_map(check_file).collect())
    }
}

fn check_file(file: &RustFile) -> Option<Finding> {
    let path = &file.path;
    let code_lines = file.text.lines().count() - test_module_len(file);
    let (rule, limit) = if path.file_name() == Some("mod.rs") {
        (Rule::ModRsTooLong, MAX_MOD_RS_LINES)
    } else if code_lines > MAX_LINES {
        (Rule::FileTooLong, MAX_LINES)
    } else {
        (Rule::FileNearLimit, WARN_LINES)
    };
    (code_lines > limit).then(|| {
        let message = format!(
            "{code_lines} lines outside the test module (limit {limit}); split it by responsibility (a file already over 300 may not grow)"
        );
        if rule == Rule::FileNearLimit {
            Finding::error(path, rule, message).counting(code_lines)
        } else {
            Finding::error(path, rule, message)
        }
    })
}

/// Lines taken by the file's top-level test modules.
fn test_module_len(file: &RustFile) -> usize {
    let Ok(ast) = &file.ast else {
        return 0;
    };
    ast.items
        .iter()
        .filter_map(|item| {
            let syn::Item::Mod(module) = item else {
                return None;
            };
            let (brace, _) = module.content.as_ref()?;
            let plain = module.ident == "tests"
                && matches!(module.vis, syn::Visibility::Inherited)
                && has_cfg_test(&module.attrs)
                && !module.attrs.iter().any(|a| a.path().is_ident("path"));
            let first = module.attrs.first()?;
            plain.then(|| {
                let start = first.pound_token.span.byte_range().start;
                let end = brace.span.close().byte_range().end;
                file.text[start..end].lines().count()
            })
        })
        .sum()
}

#[cfg(test)]
mod tests {
    use super::super::TableOfContents;
    use super::FileSize;
    use crate::tidy::Rule;
    use crate::tidy::rules::fixture;

    fn rules(path: &str, text: &str) -> Vec<Rule> {
        let mut found = fixture::findings(&FileSize, &[(path, text)]);
        found.extend(fixture::findings(&TableOfContents, &[(path, text)]));
        found.into_iter().map(|e| e.rule).collect()
    }

    fn lines(n: usize) -> String {
        "const _: () = ();\n".repeat(n)
    }

    #[test]
    fn closed_test_module_is_exempt_from_the_size_limit() {
        let tests = format!(
            "#[cfg(test)]\nmod tests {{\n{}}}\n",
            "    fn t() {}\n".repeat(197)
        );
        assert_eq!(
            rules("a.rs", &(lines(400) + &tests)),
            vec![Rule::FileNearLimit]
        );
    }

    #[test]
    fn unclosed_test_module_is_not_exempt() {
        let tests = format!(
            "#[cfg(test)]\nmod tests {{\n{}",
            "    fn t() {}\n".repeat(50)
        );
        assert_eq!(
            rules("a.rs", &(lines(380) + &tests)),
            vec![Rule::FileTooLong]
        );
    }

    #[test]
    fn only_a_plain_test_module_header_is_exempt() {
        let body = "    fn t() {}\n".repeat(50);
        for header in [
            "#[cfg(test)]\npub mod tests {",
            "#[cfg(test)]\nmod tests_extra {",
            "#[cfg(test)]\n#[path = \"x.rs\"]\nmod tests {",
        ] {
            let text = format!("{}{header}\n{body}}}\n", lines(380));
            assert!(
                rules("a.rs", &text).contains(&Rule::FileTooLong),
                "{header}"
            );
        }
    }

    #[test]
    fn glob_exemption_is_only_for_prelude_files() {
        let glob = "pub use a::*;\n";
        assert_eq!(rules("src/prelude.rs", glob), vec![]);
        assert_eq!(rules("src/prelude/mod.rs", glob), vec![]);
        assert_eq!(
            rules("src/prelude/extra.rs", glob),
            vec![Rule::GlobReexport]
        );
        assert_eq!(rules("src/prelude_x.rs", glob), vec![Rule::GlobReexport]);
    }
}
