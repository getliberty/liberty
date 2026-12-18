//! `rust-parse`: every `.rs` file of the workspace parses. A file without
//! an AST cannot be judged by the AST rules, so tidy fails closed on it
//! instead of skipping it.

use super::TidyRule;
use crate::tidy::model::Model;
use crate::tidy::{Finding, Rule};

/// `rust-parse`.
pub(crate) struct RustParse;

impl TidyRule for RustParse {
    fn id(&self) -> &'static str {
        "rust-parse"
    }

    fn description(&self) -> &'static str {
        "every .rs file parses, so the AST rules can judge it"
    }

    fn check(&self, model: &Model) -> anyhow::Result<Vec<Finding>> {
        Ok(model
            .rust
            .iter()
            .filter_map(|file| {
                let failure = file.ast.as_ref().err()?;
                let message = format!(
                    "tidy cannot parse this file ({}), so its AST rules cannot run; make it valid Rust",
                    failure.message
                );
                Some(Finding::error(&file.path, Rule::RustParse, message).at_line(failure.line))
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::RustParse;
    use crate::tidy::rules::fixture::lines;

    #[test]
    fn a_file_that_does_not_parse_is_an_error() {
        assert_eq!(
            lines(&RustParse, "crates/a/src/x.rs", "fn a() {}\nfn ("),
            [2]
        );
        assert_eq!(
            lines(&RustParse, "crates/a/src/x.rs", "fn a() {}\n"),
            Vec::<u32>::new()
        );
        assert_eq!(
            lines(&RustParse, "crates/a/src/x.rs", "fn a() { \"open\n"),
            [1]
        );
    }
}
