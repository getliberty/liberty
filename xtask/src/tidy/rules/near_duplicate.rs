//! `near-duplicate` detects repeated implementations. A run of copied tokens, or a function whose normalized
//! syntax tree is nearly another's, in product, xtask or console code is an
//! error on each side, counted per file in the shrink-only baseline. Test
//! code (`tests/`, `#[cfg(test)]`), benches, fixtures and generated files
//! are not judged. The clones and their calibration come from the model
//! (`model/data/clones.rs`: one jscpd run).

use camino::Utf8Path;

use super::TidyRule;
use crate::tidy::model::{CLONE_SCAN, Duplicate, Filter, Likeness, Model, Span};
use crate::tidy::{Finding, Rule};

/// `near-duplicate`.
pub(crate) struct NearDuplicate;

impl TidyRule for NearDuplicate {
    fn id(&self) -> &'static str {
        "near-duplicate"
    }

    fn description(&self) -> &'static str {
        "no second copy: 50+ copied tokens, or a function whose syntax tree is 90%+ another's (Rust in crates/ and xtask/, the console's TypeScript), is one implementation, extracted or reused"
    }

    fn check(&self, model: &Model) -> anyhow::Result<Vec<Finding>> {
        if !reaches_code(&model.filter) {
            return Ok(Vec::new());
        }
        judge(model, model.duplicates()?)
    }
}

/// Whether a run over `filter` reads any scanned code: a narrowed run over
/// other files (docs, configs) skips the jscpd run.
fn reaches_code(filter: &Filter) -> bool {
    match filter {
        Filter::Everything => true,
        Filter::Paths(paths) => paths.iter().any(|path| {
            let path = Utf8Path::new(path.trim_end_matches('/'));
            CLONE_SCAN
                .iter()
                .any(|dir| path.starts_with(dir) || Utf8Path::new(dir).starts_with(path))
        }),
    }
}

/// The findings for `duplicates` that touch the run's files: one on each
/// side of a pair of code spans.
fn judge(model: &Model, duplicates: &[Duplicate]) -> anyhow::Result<Vec<Finding>> {
    let mut findings = Vec::new();
    for duplicate in duplicates {
        let [one, other] = &duplicate.spans;
        if !(model.filter.touches(&one.path) || model.filter.touches(&other.path))
            || is_test(model, one)?
            || is_test(model, other)?
        {
            continue;
        }
        findings.push(finding(duplicate, one, other));
        findings.push(finding(duplicate, other, one));
    }
    Ok(findings)
}

/// Whether `span` is test code: a Rust file outside `crates/*/src/` and
/// `xtask/src/`, a test file, or a span that starts or ends in a
/// `#[cfg(test)]` item. The scan leaves out the console's test files.
fn is_test(model: &Model, span: &Span) -> anyhow::Result<bool> {
    if span.path.extension() != Some("rs") {
        return Ok(false);
    }
    let file = model.rust_file_or_parse(&span.path)?;
    Ok(!file.is_code() || file.is_test_line(span.first) || file.is_test_line(span.last))
}

/// The error at `here`, naming `there`, how alike they are and the fix.
fn finding(duplicate: &Duplicate, here: &Span, there: &Span) -> Finding {
    let Span { path, first, last } = there;
    let tokens = duplicate.tokens;
    let alike = match duplicate.likeness {
        Likeness::Copy => format!("repeat {path}:{first}-{last} token for token ({tokens} tokens)"),
        Likeness::Similar { percent } => format!(
            "are a near-copy of {path}:{first}-{last} ({percent}% of the syntax tree alike, {tokens} tokens)"
        ),
    };
    let message = format!(
        "lines {}-{} {alike}; keep one implementation: extract a function both call, or call the existing one",
        here.first, here.last
    );
    Finding::error(&here.path, Rule::NearDuplicate, message).at_line(here.first)
}

#[cfg(test)]
mod tests {
    use super::{NearDuplicate, judge, reaches_code};
    use crate::tidy::model::{Duplicate, Filter, Likeness, Span};
    use crate::tidy::rules::fixture::{findings, workspace};

    /// A function of well over 50 tokens, named `name`.
    fn body(name: &str) -> String {
        format!(
            "pub fn {name}(items: &[u32], limit: u32) -> Result<Vec<u32>, String> {{\n    let mut kept = Vec::with_capacity(items.len());\n    for item in items {{\n        if *item > limit {{\n            return Err(format!(\"{{item}} is over {{limit}}\"));\n        }}\n        kept.push(item.saturating_mul(2).saturating_add(1));\n    }}\n    kept.sort_unstable();\n    kept.dedup();\n    Ok(kept)\n}}\n"
        )
    }

    #[test]
    fn a_copied_function_is_an_error_on_both_sides_and_a_copy_in_test_code_is_not() {
        let tests = format!("#[cfg(test)]\nmod tests {{\n{}}}\n", body("checked"));
        let found = findings(
            &NearDuplicate,
            &[
                ("crates/a/src/x.rs", &body("doubled")),
                ("xtask/src/y.rs", &body("twice")),
                ("crates/b/src/z.rs", &tests),
                ("crates/b/tests/it/t.rs", &body("again")),
            ],
        );
        let at: Vec<(&str, Option<u32>)> =
            found.iter().map(|f| (f.path.as_str(), f.line)).collect();
        assert_eq!(
            at,
            [("crates/a/src/x.rs", Some(1)), ("xtask/src/y.rs", Some(1))]
        );
        assert!(
            found[0].message.contains("repeat xtask/src/y.rs:1-12")
                && found[0].message.contains("extract a function both call"),
            "{}",
            found[0].message
        );
    }

    #[test]
    fn only_spans_the_run_reads_are_reported_and_test_items_are_not_judged() {
        let text = format!("{}#[cfg(test)]\nmod tests {{\n{}}}\n", body("a"), body("b"));
        let (_dir, mut model) = workspace(&[
            ("crates/a/src/x.rs", &text),
            ("crates/b/src/y.rs", &body("c")),
        ]);
        let span = |path: &str, first, last| Span {
            path: path.into(),
            first,
            last,
        };
        let pair = |one, other| Duplicate {
            likeness: Likeness::Similar { percent: 93 },
            tokens: 80,
            spans: [one, other],
        };
        let duplicates = [
            pair(
                span("crates/a/src/x.rs", 1, 12),
                span("crates/b/src/y.rs", 1, 12),
            ),
            pair(
                span("crates/a/src/x.rs", 15, 26),
                span("crates/b/src/y.rs", 1, 12),
            ),
        ];
        let all = judge(&model, &duplicates).unwrap();
        assert_eq!(all.len(), 2, "{all:#?}");
        assert!(
            all[1]
                .message
                .contains("93% of the syntax tree alike, 80 tokens"),
            "{}",
            all[1].message
        );

        model.filter = Filter::Paths(vec!["crates/c/src/w.rs".into()]);
        assert_eq!(judge(&model, &duplicates).unwrap(), []);
    }

    #[test]
    fn a_narrowed_run_over_no_scanned_code_skips_the_scan() {
        let over = |paths: &[&str]| {
            reaches_code(&Filter::Paths(
                paths.iter().map(|p| (*p).to_owned()).collect(),
            ))
        };
        assert!(over(&["crates/a/src/x.rs"]));
        assert!(over(&["apps/console/src/main.tsx"]));
        assert!(over(&["apps/"]));
        assert!(!over(&[
            "docs/architecture/structure.md",
            ".config/tools.toml"
        ]));
        assert!(reaches_code(&Filter::Everything));
    }
}
