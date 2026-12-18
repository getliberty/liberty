//! `attributes` (`allow` is clippy `allow_attributes`): no `#[path]`, and
//! `#[ignore]` only as `#[ignore = "requires: <tool>"]` for a known tool.
//! Read from the tokens, so every attribute counts, also inside macro
//! bodies and inside each `cfg_attr`, and none inside a string or comment.

use std::ops::Range;

use crate::tidy::model::{LitKind, Model, RustFile, TokKind};
use crate::tidy::rules::TidyRule;
use crate::tidy::{Finding, Rule};

/// What an environment-gated test may require: `#[ignore = "requires: <tool>"]`.
/// `vendor` is a fetched upstream checkout (`cargo xtask upstream`).
const IGNORE_TOOLS: &[&str] = &["postgres", "docker", "network", "node", "browser", "vendor"];

/// `attributes`.
pub(crate) struct Attributes;

impl TidyRule for Attributes {
    fn id(&self) -> &'static str {
        "attributes"
    }

    fn description(&self) -> &'static str {
        "no `#[path]`; `#[ignore]` only as `#[ignore = \"requires: <tool>\"]`"
    }

    fn check(&self, model: &Model) -> anyhow::Result<Vec<Finding>> {
        let mut findings = Vec::new();
        for file in &model.rust {
            let toks = &file.tokens.toks;
            for (at, tok) in toks.iter().enumerate() {
                if file.punct_at(at) != Some('#') {
                    continue;
                }
                let open = if file.punct_at(at + 1) == Some('!') {
                    at + 2
                } else {
                    at + 1
                };
                if !matches!(toks.get(open).map(|t| t.kind), Some(TokKind::Open(_))) {
                    continue;
                }
                let close = file.tokens.skip_group(open) - 1;
                check_item(file, open + 1..close, tok.line, &mut findings);
            }
        }
        findings.sort();
        Ok(findings)
    }
}

/// Checks the attribute item in tokens `item`, recursing into `cfg_attr`.
fn check_item(file: &RustFile, item: Range<usize>, line: u32, findings: &mut Vec<Finding>) {
    let mut report = |rule, message: &str| {
        findings.push(Finding::error(&file.path, rule, message).at_line(line));
    };
    match file.ident_at(item.start) {
        Some("path") => report(
            Rule::PathAttribute,
            "`#[path]` hides where a module lives; name the file after the module",
        ),
        Some("ignore") if !is_gated_ignore(file, item.clone()) => report(
            Rule::IgnoredTest,
            &format!(
                "ignore only environment-gated tests, as `#[ignore = \"requires: <tool>\"]` with a tool of [{}]",
                IGNORE_TOOLS.join(", ")
            ),
        ),
        Some("cfg_attr") => {
            let open = item.start + 1;
            if !matches!(
                file.tokens.get(open).map(|t| t.kind),
                Some(TokKind::Open(_))
            ) {
                return;
            }
            let close = file.tokens.skip_group(open) - 1;
            for part in file.split_top_level(open + 1..close).into_iter().skip(1) {
                check_item(file, part, line, findings);
            }
        }
        _ => {}
    }
}

/// `ignore = "requires: <tool>..."` with a tool of [`IGNORE_TOOLS`].
fn is_gated_ignore(file: &RustFile, item: Range<usize>) -> bool {
    let toks = &file.tokens.toks;
    if item.len() != 3 || file.punct_at(item.start + 1) != Some('=') {
        return false;
    }
    let Some(literal) = file.tokens.literal(&toks[item.start + 2]) else {
        return false;
    };
    let reason = (literal.kind == LitKind::Str)
        .then(|| literal.value.strip_prefix("requires: "))
        .flatten();
    reason.is_some_and(|reason| {
        reason
            .split(|c: char| !(c.is_alphanumeric() || c == '-'))
            .next()
            .is_some_and(|tool| IGNORE_TOOLS.contains(&tool))
    })
}

#[cfg(test)]
mod tests {
    use super::Attributes;
    use crate::tidy::Rule;
    use crate::tidy::rules::fixture;

    fn rules(text: &str) -> Vec<Rule> {
        fixture::findings(&Attributes, &[("crates/a/src/x.rs", text)])
            .into_iter()
            .map(|e| e.rule)
            .collect()
    }

    #[test]
    fn cfg_attr_cannot_smuggle_ignore_or_path() {
        assert_eq!(rules("#[cfg_attr(all(), ignore)]"), [Rule::IgnoredTest]);
        assert_eq!(
            rules("#[cfg_attr(all(), path = \"x.rs\")]"),
            [Rule::PathAttribute]
        );
        assert_eq!(
            rules("#[cfg_attr(unix, cfg_attr(all(), test, ignore = \"slow, really\"))]"),
            [Rule::IgnoredTest]
        );
        assert_eq!(
            rules("#[cfg_attr(not(ci), ignore = \"requires: docker\")]"),
            []
        );
    }

    #[test]
    fn every_attribute_on_a_line_is_checked() {
        assert_eq!(rules("#[test] #[ignore] fn a() {}"), [Rule::IgnoredTest]);
        assert_eq!(
            rules("#[test] #[path = \"y.rs\"] mod b;"),
            [Rule::PathAttribute]
        );
    }

    #[test]
    fn ignore_reason_must_name_a_known_tool() {
        assert_eq!(rules("#[ignore = \"requires: postgres\"]"), []);
        assert_eq!(rules("#[ignore = \"requires: network (fetches)\"]"), []);
        for bad in [
            "#[ignore]",
            "#[ignore = \"slow; requires: postgres\"]",
            "#[ignore = \"requires: \"]",
            "#[ignore = \"requires: patience\"]",
        ] {
            assert_eq!(rules(bad), [Rule::IgnoredTest], "{bad}");
        }
    }

    #[test]
    fn attributes_inside_strings_are_not_attributes() {
        assert_eq!(rules("let s = \"#[ignore]\";"), []);
        assert_eq!(rules("#[doc = \"never ignore\"]"), []);
    }
}
