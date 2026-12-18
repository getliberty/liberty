//! Sorting the string literals of one test source file into expected URLs
//! and builder inputs; anything else that looks like a CDN URL is an error,
//! so an upstream bump that moves an expected URL somewhere this reader
//! does not look fails discovery instead of dropping cases.

use std::collections::HashMap;

use anyhow::Context as _;

use super::literal::{self, Literal};

/// The matcher whose literal argument is an expected URL.
const EXPECT_CALL: &str = ".toBe(";
/// Matchers this reader does not judge: a URL literal after one is an error.
const OTHER_MATCHERS: [&str; 4] = [
    ".toEqual(",
    ".toStrictEqual(",
    ".toMatchInlineSnapshot(",
    ".toMatch(",
];
/// The key of a builder input: an asset document's `url`.
const INPUT_KEY: &str = "url:";
/// Path segments of CDN asset URLs: a literal holding one must be classified.
const CDN_SEGMENTS: [&str; 2] = ["/images/", "/files/"];

/// What a literal of a test file is.
enum Role {
    /// The argument of `.toBe(`: an expected value.
    Expected,
    /// The value of a `url:` key: an input the builder reads.
    Input,
    /// Anything else.
    Other,
}

/// The expected URLs of one test file, named by test (`<test>`, then
/// `<test> #2`, … in the same test).
pub(super) fn expected_urls(text: &str) -> anyhow::Result<Vec<(String, String)>> {
    let mut seen: HashMap<String, usize> = HashMap::new();
    let mut found = Vec::new();
    for literal in literal::literals(text)? {
        let line = literal::line_of(text, literal.start);
        let located = || format!("line {line}: `{:.80}`", literal.raw);
        let url = literal.raw.contains("://");
        let cdn = CDN_SEGMENTS.iter().any(|s| literal.raw.contains(s));
        match role(text, &literal) {
            Role::Expected if url => {
                let value = literal.value().with_context(located)?.to_owned();
                let test = literal::enclosing_test(&text[..literal.start])
                    .with_context(|| format!("{}: naming the test", located()))?;
                let count = seen.entry(test.clone()).or_default();
                *count += 1;
                let name = if *count == 1 {
                    test
                } else {
                    format!("{test} #{count}")
                };
                found.push((name, value));
            }
            Role::Input => {}
            _ if cdn => anyhow::bail!(
                "{}: a CDN URL that is neither a `.toBe(` expectation nor a `url:` input; teach discovery about it",
                located()
            ),
            Role::Other if url && after_any(text, &literal, &OTHER_MATCHERS) => anyhow::bail!(
                "{}: a URL expected by a matcher discovery does not judge",
                located()
            ),
            Role::Expected | Role::Other => {}
        }
    }
    Ok(found)
}

fn role(text: &str, literal: &Literal) -> Role {
    if after_any(text, literal, &[EXPECT_CALL]) {
        Role::Expected
    } else if after_any(text, literal, &[INPUT_KEY]) {
        Role::Input
    } else {
        Role::Other
    }
}

/// Whether `literal` directly follows (whitespace aside) one of `tokens`.
fn after_any(text: &str, literal: &Literal, tokens: &[&str]) -> bool {
    let before = text[..literal.start].trim_end();
    tokens.iter().any(|token| before.ends_with(token))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_url_literals_of_to_be_per_test() {
        let text = r#"
const fixture = {asset: {url: 'https://cdn.example/images/p/d/in-1x1.png'}}
describe('d', () => {
  test('one', () => {
    expect(f()).toBe(
      'https://cdn.example/images/p/d/a-1x1.png'
    )
    expect(x).toBe(true)
    expect(y).toBe("https://cdn.example/images/p/d/b-1x1.png?w=2")
  })
  it("two", () => {
    expect(z).toBe('not a url')
    expect(z).toBe(`https://cdn.example/files/p/d/c.pdf`)
  })
})"#;
        assert_eq!(
            expected_urls(text).unwrap(),
            [
                (
                    "one".into(),
                    "https://cdn.example/images/p/d/a-1x1.png".into()
                ),
                (
                    "one #2".into(),
                    "https://cdn.example/images/p/d/b-1x1.png?w=2".into()
                ),
                ("two".into(), "https://cdn.example/files/p/d/c.pdf".into()),
            ]
        );
    }

    #[test]
    fn anything_it_cannot_classify_is_an_error() {
        for text in [
            // a URL held in a variable, then compared by name
            "test('a', () => { const u = 'https://c/images/p/d/a-1x1.png'; expect(x).toBe(u) })",
            // another matcher
            "test('a', () => { expect(x).toEqual('https://c/images/p/d/a-1x1.png') })",
            "test('a', () => { expect(x).toMatchInlineSnapshot('https://c/x') })",
            // an escape in an expected value
            r"test('a', () => { expect(x).toBe('https://c/images/p/d/a\'-1x1.png') })",
            // outside a test, or after a block that hides the test name
            "expect(x).toBe('https://c/images/p/d/a-1x1.png')",
            "test('a', () => {}); describe('b', () => { expect(x).toBe('https://c/x') })",
        ] {
            assert!(expected_urls(text).is_err(), "{text}");
        }
    }
}
