//! `pattern-audit` reports these patterns in non-test product code for review.
//! - debt markers: `TODO`, `XXX`, `FIXME` (except the agreed
//!   `FIXME(compat-<area>): …`), `hack`, `for now`;
//! - parsing Debug or Display output: `format!("{:?}"…)`, and `.to_string()`
//!   compared with `contains`/`starts_with`/`ends_with`/`==`;
//! - stringly errors: `Result<…, String>` and `Err(format!(`;
//! - sentinels for "absent": `-1`, `<int>::MAX` or `""` returned or used as
//!   the fallback of `unwrap_or`.

use crate::tidy::model::{LitKind, Model, RustFile, TokKind};
use crate::tidy::rules::TidyRule;
use crate::tidy::{Finding, Rule};

/// `pattern-audit`.
pub(crate) struct Patterns;

impl TidyRule for Patterns {
    fn id(&self) -> &'static str {
        "pattern-audit"
    }

    fn description(&self) -> &'static str {
        "warns on patterns the audit records and never copies: debt markers, parsed Debug output, stringly errors, sentinels"
    }

    fn check(&self, model: &Model) -> anyhow::Result<Vec<Finding>> {
        let mut findings = Vec::new();
        for file in model.product_files() {
            let code = without_string_contents(file);
            for ((number, line), code) in file.lines().zip(code.lines()) {
                if file.is_test_line(number) || line.trim_start().starts_with("//") {
                    continue;
                }
                for what in line_patterns(line, code) {
                    let message =
                        format!("{what}: fix it, or record it in the pattern audit; never copy it");
                    findings.push(
                        Finding::warning(&file.path, Rule::PatternAudit, message).at_line(number),
                    );
                }
            }
        }
        Ok(findings)
    }
}

/// `file`'s text with the contents of its string literals removed (quotes
/// and line breaks kept), from the tokens: raw strings and quotes in char
/// literals cannot confuse it.
fn without_string_contents(file: &RustFile) -> String {
    let mut out = String::with_capacity(file.text.len());
    let mut from = 0;
    for tok in &file.tokens.toks {
        let TokKind::Lit { .. } = tok.kind else {
            continue;
        };
        if file.tokens.literal(tok).map(|l| l.kind) != Some(LitKind::Str) {
            continue;
        }
        let source = file.slice(tok.start, tok.end);
        let (Some(open), Some(close)) = (source.find('"'), source.rfind('"')) else {
            continue;
        };
        out.push_str(file.slice(from, tok.start + open + 1));
        out.extend(source[open + 1..close].chars().filter(|&c| c == '\n'));
        from = tok.start + close;
    }
    out.push_str(file.slice(from, file.text.len()));
    out
}

/// The audited patterns on one source line `line`, whose `code` is the line
/// with its string literal contents removed.
fn line_patterns(line: &str, code: &str) -> Vec<&'static str> {
    let mut found = Vec::new();
    let (code, comment) = code.split_once("//").unwrap_or((code, ""));
    if has_marker(comment) {
        found.push("a debt marker (TODO, FIXME, XXX, hack, for now)");
    }
    let raw: String = line.chars().filter(|c| !c.is_whitespace()).collect();
    let compact: String = code.chars().filter(|c| !c.is_whitespace()).collect();
    if raw.contains("format!(\"{:?}\"") || parses_display(&compact) {
        found.push("Debug or Display output parsed as data");
    }
    if stringly_result(&compact) || compact.contains("Err(format!(") {
        found.push("a stringly error (`Result<_, String>`, `Err(format!(…))`)");
    }
    if sentinel(&raw) {
        found.push("a sentinel standing for \"absent\" (`-1`, `::MAX`, `\"\"`)");
    }
    found
}

fn has_marker(comment: &str) -> bool {
    let lower = comment.to_ascii_lowercase();
    let fixme = comment
        .match_indices("FIXME")
        .any(|(at, word)| !comment[at + word.len()..].starts_with("(compat-"));
    fixme
        || comment.contains("TODO")
        || comment.contains("XXX")
        || lower.contains("for now")
        || lower
            .match_indices("hack")
            .any(|(at, word)| !lower[at + word.len()..].starts_with(char::is_alphabetic))
}

fn parses_display(compact: &str) -> bool {
    [".contains(", ".starts_with(", ".ends_with(", "=="]
        .iter()
        .any(|compare| compact.contains(&format!(".to_string(){compare}")))
}

fn stringly_result(compact: &str) -> bool {
    compact.match_indices("Result<").any(|(at, word)| {
        compact[at + word.len()..]
            .split('>')
            .next()
            .is_some_and(|args| args.ends_with(",String"))
    })
}

/// `raw` is the line without whitespace, literals kept. `-1` and `""` count
/// returned or as an `unwrap_or` fallback; `<int>::MAX` only returned (as a
/// fallback it is usually saturation, e.g. `u32::try_from(n).unwrap_or(u32::MAX)`).
fn sentinel(raw: &str) -> bool {
    ["return", "unwrap_or("].iter().any(|&lead| {
        raw.match_indices(lead).any(|(at, word)| {
            let value = &raw[at + word.len()..];
            let minus_one = value.starts_with("-1")
                && !value[2..].starts_with(|c: char| c.is_ascii_digit() || c == '.');
            let max = lead == "return"
                && value
                    .split_once("::MAX")
                    .is_some_and(|(int, _)| matches!(int, "usize" | "u64" | "u32" | "i64" | "i32"));
            minus_one || value.starts_with("\"\"") || max
        })
    })
}

#[cfg(test)]
mod tests {
    use super::line_patterns as patterns_of;

    /// `line` with its (single-line, plain) string literal contents removed,
    /// as the model's tokens give it.
    fn line_patterns(line: &str) -> Vec<&'static str> {
        let mut code = String::new();
        let (mut inside, mut escaped) = (false, false);
        for c in line.chars() {
            if c == '"' && !escaped {
                inside = !inside;
                code.push(c);
            } else if !inside {
                code.push(c);
            }
            escaped = inside && !escaped && c == '\\';
        }
        patterns_of(line, &code)
    }

    #[test]
    fn each_detector_fires_on_its_pattern() {
        for line in [
            "    // TODO: handle drafts",
            "    let x = y; // hack around the parser",
            "    // for now we ignore perspectives",
            "    // FIXME: later",
            "    if format!(\"{:?}\", kind).contains(\"Draft\") {",
            "    if err.to_string().starts_with(\"unknown\") {",
            "fn parse(s: &str) -> Result<u8, String> {",
            "        return Err(format!(\"bad {s}\"));",
            "        return -1;",
            "        return usize::MAX;",
            "    name.unwrap_or(\"\")",
        ] {
            assert_eq!(
                line_patterns(line).len(),
                1,
                "{line}: {:?}",
                line_patterns(line)
            );
        }
    }

    #[test]
    fn agreed_and_ordinary_code_passes() {
        for line in [
            "    // FIXME(compat-groq): approximates score(); replaced by BM25",
            "    // a hackney carriage, then -1 in the docs",
            "    let todo = 1;",
            "    let s = format!(\"{value:?}\");",
            "    return -1.5;",
            "    let n = u32::try_from(n).unwrap_or(u32::MAX);",
            "    NAMES.get(i).copied().unwrap_or(\"Unknown\")",
            "    return x - 1;",
            "fn f() -> Result<u8, Error> {",
            "    let label = \"TODO list\";",
        ] {
            assert!(
                line_patterns(line).is_empty(),
                "{line}: {:?}",
                line_patterns(line)
            );
        }
    }
}
