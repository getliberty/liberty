//! Just enough TypeScript to read the expected values of the pinned tests:
//! the string literals of a file (comments skipped) and the name of the
//! test around a position. Anything it cannot read unambiguously is an
//! error, never a guess.

use anyhow::Context as _;

/// The calls that open a test whose name is its first argument.
const TEST_CALLS: [&str; 2] = ["test(", "it("];
/// Calls that open a block in which [`TEST_CALLS`] naming does not hold: a
/// value after one of these and before the next test cannot be named.
const OTHER_BLOCKS: [&str; 10] = [
    "describe(",
    "describe.each(",
    "test.each(",
    "it.each(",
    "test.skip(",
    "it.skip(",
    "test.only(",
    "it.only(",
    "test.todo(",
    "test.concurrent(",
];

/// One string literal of a source file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Literal {
    /// Byte offset of the opening quote.
    pub(super) start: usize,
    /// The text between the quotes, as written (escapes not resolved).
    pub(super) raw: String,
}

impl Literal {
    /// The value, refusing what this reader does not resolve: escapes and
    /// `${…}` interpolation.
    pub(super) fn value(&self) -> anyhow::Result<&str> {
        anyhow::ensure!(
            !self.raw.contains('\\') && !self.raw.contains("${"),
            "string literal with escapes or interpolation: {:.60}; extend the reader before using it",
            self.raw
        );
        Ok(&self.raw)
    }
}

/// Every `'…'`, `"…"` and `` `…` `` literal of `text`, skipping `//` and
/// `/* */` comments. O(n).
pub(super) fn literals(text: &str) -> anyhow::Result<Vec<Literal>> {
    let bytes = text.as_bytes();
    let mut found = Vec::new();
    let mut at = 0;
    while let Some(&byte) = bytes.get(at) {
        match (byte, bytes.get(at + 1)) {
            (b'/', Some(b'/')) => at = text[at..].find('\n').map_or(bytes.len(), |n| at + n),
            (b'/', Some(b'*')) => {
                let end = text[at + 2..]
                    .find("*/")
                    .with_context(|| format!("line {}: unterminated comment", line_of(text, at)))?;
                at += 2 + end + 2;
            }
            (b'\'' | b'"' | b'`', _) => {
                let end = closing_quote(bytes, at).with_context(|| {
                    format!("line {}: unterminated string literal", line_of(text, at))
                })?;
                found.push(Literal {
                    start: at,
                    raw: text[at + 1..end].to_owned(),
                });
                at = end + 1;
            }
            _ => at += 1,
        }
    }
    Ok(found)
}

/// The offset of the quote closing the literal opened at `open`.
fn closing_quote(bytes: &[u8], open: usize) -> Option<usize> {
    let quote = *bytes.get(open)?;
    let mut at = open + 1;
    while let Some(&byte) = bytes.get(at) {
        match byte {
            b'\\' => at += 2,
            _ if byte == quote => return Some(at),
            _ => at += 1,
        }
    }
    None
}

/// The 1-based line of byte offset `at`.
pub(super) fn line_of(text: &str, at: usize) -> usize {
    text[..at].matches('\n').count() + 1
}

/// The name of the test that `before` (the text up to a position) is in:
/// the last `test('<name>'`/`it('<name>'`. An error when no test opens
/// there, when a [`OTHER_BLOCKS`] call opens after the last test, or when
/// the name is not a plain literal.
pub(super) fn enclosing_test(before: &str) -> anyhow::Result<String> {
    let last = |calls: &[&'static str]| {
        calls
            .iter()
            .flat_map(|call| before.match_indices(call))
            .filter(|(at, _)| starts_a_word(before, *at))
            .max_by_key(|(at, _)| *at)
    };
    let (at, call) = last(&TEST_CALLS).context("not inside a `test(` or `it(`")?;
    if let Some((other, block)) = last(&OTHER_BLOCKS).filter(|(other, _)| *other > at) {
        anyhow::bail!(
            "line {}: `{block}` opens after the last `{call}`, so the test name is ambiguous",
            line_of(before, other)
        );
    }
    let rest = &before[at + call.len()..];
    let name = literals(rest)?
        .into_iter()
        .next()
        .filter(|literal| rest[..literal.start].trim().is_empty())
        .with_context(|| {
            format!(
                "line {}: `{call}` without a literal name",
                line_of(before, at)
            )
        })?;
    Ok(name.value()?.to_owned())
}

/// Whether the match at `at` is a whole identifier (`it(` but not `edit(`).
fn starts_a_word(text: &str, at: usize) -> bool {
    text[..at]
        .chars()
        .next_back()
        .is_none_or(|c| !(c.is_alphanumeric() || matches!(c, '_' | '$' | '.')))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raws(text: &str) -> Vec<String> {
        literals(text).unwrap().into_iter().map(|l| l.raw).collect()
    }

    #[test]
    fn finds_literals_and_skips_comments() {
        assert_eq!(
            raws("a('x', \"y\") // 'no'\n/* \"no\" */ `t` 'e\\'s'"),
            ["x", "y", "t", "e\\'s"]
        );
        assert!(literals("'open").is_err());
        assert!(literals("/* open").is_err());
    }

    #[test]
    fn values_refuse_escapes_and_interpolation() {
        let value = |text: &str| literals(text).unwrap()[0].value().map(str::to_owned);
        assert_eq!(value("'a b'").unwrap(), "a b");
        assert!(value(r"'a\'b'").is_err());
        assert!(value("`${x}`").is_err());
    }

    #[test]
    fn names_the_last_test_by_whole_word() {
        let text = "test('first', () => {}) it('second', () => { edit('no'); x.it('no')";
        assert_eq!(enclosing_test(text).unwrap(), "second");
        assert!(enclosing_test("nothing").is_err());
    }

    #[test]
    fn an_ambiguous_or_computed_name_is_an_error() {
        assert!(enclosing_test("test('a', () => {}) describe('b', () => {").is_err());
        assert!(enclosing_test("test('a', () => {}) test.each([1])('c', () => {").is_err());
        assert!(enclosing_test("test(name, () => {").is_err());
    }
}
