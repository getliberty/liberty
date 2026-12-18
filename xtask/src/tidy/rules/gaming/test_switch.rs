//! `test-switch`: product code behaves the same under test. Read from the
//! tokens (so layout, comments and string literals change nothing). Any
//! `cfg(...)`, `cfg!(...)` or `cfg_attr(<predicate>, ...)` whose predicate
//! names `test` or `debug_assertions` is a switch (conformance runs dev
//! builds, production runs release builds; `debug_assert!` stays fine),
//! except exactly `#[cfg(test)]` on a `mod`, `fn`, `impl` or `struct` (never
//! on `use`: that can shadow real code). Code inside such a gated item is
//! test code and not judged. Reading a test-runner or CI environment
//! variable (literal or `concat!`) is a switch too.

use crate::tidy::model::{Model, RustFile, TokKind};
use crate::tidy::rules::TidyRule;
use crate::tidy::{Finding, Rule};

/// `cfg` atoms that differ between a test or dev run and production.
const SWITCH_ATOMS: &[&str] = &["test", "debug_assertions"];

/// What a `#[cfg(test)]` may gate (after its visibility).
const TEST_ITEMS: &[&str] = &["mod", "fn", "impl", "struct"];

/// Qualifiers that may precede `fn`.
const FN_QUALIFIERS: &[&str] = &["const", "async", "unsafe"];

/// Whether `name` is an environment variable that says "a test or CI runs".
fn is_test_env(name: &str) -> bool {
    name == "CI"
        || ["NEXTEST", "RUST_TEST", "GITHUB_"]
            .iter()
            .any(|p| name.starts_with(p))
}

/// `test-switch`.
pub(crate) struct TestSwitch;

impl TidyRule for TestSwitch {
    fn id(&self) -> &'static str {
        "test-switch"
    }

    fn description(&self) -> &'static str {
        "product code behaves the same under test: no cfg(test)/debug_assertions switches, no test or CI detection"
    }

    fn check(&self, model: &Model) -> anyhow::Result<Vec<Finding>> {
        let mut findings = Vec::new();
        for file in model.product_files() {
            let mut report = |line: u32, problem: String| {
                findings.push(
                    Finding::error(
                        &file.path,
                        Rule::TestSwitch,
                        format!(
                            "{problem} in product code; behave the same under test (spec §7.5): inject the difference (a parameter or trait) instead"
                        ),
                    )
                    .at_line(line),
                );
            };
            for (at, tok) in file.tokens.toks.iter().enumerate() {
                if !file.is_gated_test(tok)
                    && let Some(problem) = judge_cfg(file, at)
                {
                    report(tok.line, problem);
                }
            }
            for (line, text) in file.strings() {
                if is_test_env(text) {
                    report(line, format!("`{text}` detects a test or CI run"));
                }
            }
            for (line, joined) in file.concats() {
                if is_test_env(&joined) {
                    report(
                        line,
                        format!("`concat!` building `{joined}` detects a test or CI run"),
                    );
                }
            }
        }
        findings.sort();
        findings.dedup();
        Ok(findings)
    }
}

/// The problem with the `cfg` at token `at`, if it is one whose predicate
/// names a [`SWITCH_ATOMS`] atom and it is not an allowed `#[cfg(test)]`.
fn judge_cfg(file: &RustFile, at: usize) -> Option<String> {
    let name = file.ident_at(at)?;
    let open = match name {
        "cfg" if file.punct_at(at + 1) == Some('!') => at + 2,
        "cfg" | "cfg_attr" => at + 1,
        _ => return None,
    };
    let toks = &file.tokens.toks;
    if !matches!(toks.get(open)?.kind, TokKind::Open(_)) {
        return None;
    }
    let close = file.tokens.skip_group(open) - 1;
    // The predicate: the whole group, or for `cfg_attr` up to its first
    // top-level comma.
    let end = if name == "cfg_attr" {
        file.split_top_level(open + 1..close)[0].end
    } else {
        close
    };
    let names_atom = (open + 1..end).any(|i| {
        file.ident_at(i)
            .is_some_and(|ident| SWITCH_ATOMS.contains(&ident))
    });
    if !names_atom {
        return None;
    }
    let outer_attribute = at >= 2
        && file.punct_at(at - 2) == Some('#')
        && matches!(toks[at - 1].kind, TokKind::Open(_))
        && name == "cfg"
        && open == at + 1;
    let exact = outer_attribute
        && close == open + 2
        && file.ident_at(open + 1) == Some("test")
        && matches!(toks.get(close + 1).map(|t| t.kind), Some(TokKind::Close(_)));
    if !exact {
        let shown: String = file
            .slice(toks[at].start, toks[close].end)
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect();
        return Some(format!(
            "`{shown}` switches on being tested or a debug build"
        ));
    }
    (!gates_item(file, close + 2)).then(|| {
        "`#[cfg(test)]` may gate only a mod, fn, impl or struct, never a `use` or statement"
            .to_owned()
    })
}

/// Whether the tokens from `at` (after an attribute) are, past further
/// outer attributes and a visibility, a [`TEST_ITEMS`] item.
fn gates_item(file: &RustFile, mut at: usize) -> bool {
    let toks = &file.tokens.toks;
    while file.punct_at(at) == Some('#')
        && matches!(toks.get(at + 1).map(|t| t.kind), Some(TokKind::Open(_)))
    {
        at = file.tokens.skip_group(at + 1);
    }
    if file.ident_at(at) == Some("pub") {
        at += 1;
        if matches!(toks.get(at).map(|t| t.kind), Some(TokKind::Open(_))) {
            at = file.tokens.skip_group(at);
        }
    }
    let Some(word) = file.ident_at(at) else {
        return false;
    };
    TEST_ITEMS.contains(&word)
        || (FN_QUALIFIERS.contains(&word) && file.ident_at(at + 1) == Some("fn"))
}

#[cfg(test)]
mod tests {
    use super::TestSwitch;
    use crate::tidy::rules::fixture;

    fn lines(product: &str) -> Vec<u32> {
        fixture::lines(&TestSwitch, "crates/a/src/lib.rs", product)
    }

    #[test]
    fn plain_cfg_test_on_items_is_allowed() {
        let ok = "#[cfg(test)]\nmod fixtures;\n#[cfg(test)]\n#[doc(hidden)]\npub(crate) fn helper() {}\n#[cfg(test)]\nimpl A {}\n#[cfg( test )]\nstruct B;\n";
        assert_eq!(lines(ok), Vec::<u32>::new());
    }

    #[test]
    fn rejects_every_cfg_test_switch() {
        for bad in [
            "fn a() -> bool { cfg!(test) }",
            "#[cfg(not(test))]\nfn real() {}",
            "#[cfg(any(not(test)))]\nfn real() {}",
            "#[cfg(not( test ))]\nfn real() {}",
            "fn a() -> bool { cfg!(any(test)) }",
            "#[cfg_attr(\n    not(test),\n    expect(dead_code)\n)]\nfn a() {}",
            "use real::*;\n#[cfg(test)]\nuse fake::evaluate;",
            "fn a() { let x = 1; #[cfg(test)] let x = 2; }",
        ] {
            assert_eq!(lines(bad).len(), 1, "{bad}");
        }
    }

    #[test]
    fn debug_assertions_is_a_switch_like_test() {
        // Conformance runs dev builds and production runs release builds.
        for bad in [
            "fn a() -> bool { cfg!(debug_assertions) }",
            "#[cfg(debug_assertions)]\nfn fake() {}",
            "#[cfg(not(debug_assertions))]\nfn real() {}",
            "#[cfg_attr(debug_assertions, derive(Debug))]\nstruct A;",
        ] {
            assert_eq!(lines(bad).len(), 1, "{bad}");
        }
        assert_eq!(
            lines("fn a(x: u8) { debug_assert!(x > 0); debug_assert_eq!(x, 1); }"),
            Vec::<u32>::new()
        );
    }

    #[test]
    fn rejects_test_and_ci_environment_detection() {
        for bad in [
            "fn b() { std::env::var(\"CI\").ok(); }",
            "fn b() { std::env::var(concat!(\"C\", \"I\")).ok(); }",
            "fn b() { std::env::var(\"NEXTEST_EXECUTION_MODE\").ok(); }",
            "fn b() { std::env::var(\"RUST_TEST_NOCAPTURE\").ok(); }",
            "fn b() { std::env::var(\"GITHUB_RUN_ID\").ok(); }",
        ] {
            assert_eq!(lines(bad), [1], "{bad}");
        }
        assert_eq!(
            lines("fn b() { std::env::var(\"LIBERTY_LISTEN\").ok(); }"),
            Vec::<u32>::new()
        );
    }

    #[test]
    fn code_inside_a_gated_test_item_is_test_code() {
        let ok = "#[cfg(test)]\nmod tests {\n    fn a() -> bool { cfg!(test) }\n}\n";
        assert_eq!(lines(ok), Vec::<u32>::new());
        // A raw string shaped like a test module hides nothing.
        let bad =
            "const S: &str = r\"\n#[cfg(test)]\nmod tests {\n\";\nfn a() -> bool { cfg!(test) }\n";
        assert_eq!(lines(bad), [5]);
        let bad = "#[cfg(test)]\nconst A: bool = cfg!(debug_assertions);\n";
        assert_eq!(lines(bad), [1, 2]);
    }
}
