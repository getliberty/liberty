//! Judging one expected URL: Liberty must read every part of it exactly,
//! as upstream's own `toBe`/`toMatchSnapshot` compare the whole string.
//!
//! A case passes when
//!
//! 1. its path (if it is a whole URL) parses as a `CdnPath` and writes back
//!    byte for byte (the host is configuration, not judged), and
//! 2. its query parses under `CompatPolicy::strict()` (no clamping, no
//!    ignored invalid value, no repeat), and
//! 3. the parsed `TransformParams`, written back by `query_pairs`, give the
//!    URL's decoded `(key, value)` pairs exactly, in the same order (the
//!    writer uses `@sanity/image-url`'s order, so order is compared too).
//!
//! Limit: a parameter read into the wrong field the same way by the parser
//! and the writer (say `w` stored as height and written from height as
//! `w`) round-trips here. Only recorded CDN fixtures (task H2, judged in
//! A15) can catch that.

use liberty_image::compat::CompatPolicy;
use liberty_image::params::{CdnPath, TransformParams};
use serde_json::Value;

use crate::report::Outcome;

/// Decoded query pairs, in order.
type Pairs = Vec<(String, String)>;

/// The outcome of `expected`, a URL or a bare query string.
pub(super) fn judge(expected: &str) -> Outcome {
    match check(expected, &read_strict) {
        Ok(()) => Outcome::Pass,
        Err(diff) => Outcome::Fail {
            expected: Some(Value::String(expected.to_owned())),
            actual: None,
            diff,
        },
    }
}

/// Liberty's reading of a query: strict parse, then the canonical writer.
fn read_strict(pairs: &Pairs) -> Result<Pairs, String> {
    let params = TransformParams::from_pairs_with(pairs.iter().cloned(), &CompatPolicy::strict())
        .map_err(|error| error.to_string())?;
    Ok(params
        .query_pairs()
        .into_iter()
        .map(|(key, value)| (key.to_owned(), value))
        .collect())
}

/// Judges `expected` with `read` standing for the query reader (tests
/// pass deliberately wrong readers to show a misread value fails).
fn check(expected: &str, read: &dyn Fn(&Pairs) -> Result<Pairs, String>) -> Result<(), String> {
    let (path, query) = split(expected);
    if let Some(path) = path {
        let parsed = CdnPath::parse(path).map_err(|error| error.to_string())?;
        let written = parsed.to_string();
        if written != path {
            return Err(format!("path `{path}` is written back as `{written}`"));
        }
    }
    let pairs: Pairs = url::form_urlencoded::parse(query.as_bytes())
        .into_owned()
        .collect();
    let written = read(&pairs).map_err(|error| format!("query `{query}`: {error}"))?;
    if written != pairs {
        return Err(format!(
            "query `{query}` is read as `{}`",
            written
                .iter()
                .map(|(key, value)| format!("{key}={value}"))
                .collect::<Vec<_>>()
                .join("&")
        ));
    }
    Ok(())
}

/// A whole URL's path and query; a bare query string has no path.
pub(super) fn split(expected: &str) -> (Option<&str>, &str) {
    let Some((_, after_scheme)) = expected.split_once("://") else {
        return (None, expected);
    };
    // No `/` after the host: the URL names no path and has no query.
    let path_and_query = after_scheme.find('/').map_or("", |at| &after_scheme[at..]);
    match path_and_query.split_once('?') {
        Some((path, query)) => (Some(path), query),
        None => (Some(path_and_query), ""),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PATH: &str = "/images/p1/production/abc-20x10.png";

    fn passes(expected: &str) -> bool {
        judge(expected).is_pass()
    }

    #[test]
    fn whole_urls_and_bare_queries_pass_when_every_part_is_read() {
        assert!(passes(&format!("https://cdn.example{PATH}")));
        assert!(passes(&format!(
            "https://cdn.example{PATH}?rect=1,2,3,4&w=10&h=5"
        )));
        assert!(passes(&format!("https://cdn.example{PATH}/vanity")));
        assert!(passes("flip=hv&fm=png&dl=a.png"));
        assert!(passes(""));
    }

    #[test]
    fn unread_refused_or_reordered_parts_fail() {
        assert!(!passes(
            "https://cdn.example/media-libraries/l1/images/abc-1x1.png"
        ));
        assert!(!passes(&format!("https://cdn.example{PATH}?unknown=1")));
        assert!(!passes("w=10&w=20"));
        assert!(!passes("fp-x=10"));
        assert!(!passes("q=101"));
        assert!(!passes("h=5&w=10"));
        assert!(!passes("flip=vh"));
    }

    /// A reader that parses correctly, then lets `misread` corrupt the result.
    fn misreading(misread: fn(&mut Pairs)) -> impl Fn(&Pairs) -> Result<Pairs, String> {
        move |pairs| {
            let mut written = read_strict(pairs)?;
            misread(&mut written);
            Ok(written)
        }
    }

    fn set(pairs: &mut Pairs, key: &str, value: &str) {
        for pair in pairs.iter_mut().filter(|(k, _)| k == key) {
            value.clone_into(&mut pair.1);
        }
    }

    #[test]
    fn a_misread_value_fails() {
        let query = "rect=10,20,30,40&fp-x=0.5&flip=hv&w=100&h=80&or=90&min-h=150";
        assert_eq!(check(query, &read_strict), Ok(()));
        let misreads: [fn(&mut Pairs); 6] = [
            |p| {
                set(p, "w", "80");
                set(p, "h", "100");
            },
            |p| set(p, "rect", "20,10,30,40"),
            |p| set(p, "fp-x", "5"),
            |p| set(p, "flip", "h"),
            |p| set(p, "or", "180"),
            |p| {
                p.iter_mut()
                    .filter(|(k, _)| k == "min-h")
                    .for_each(|pair| "max-h".clone_into(&mut pair.0));
            },
        ];
        for misread in misreads {
            assert!(check(query, &misreading(misread)).is_err());
        }
    }

    #[test]
    fn splits_urls_from_queries() {
        assert_eq!(split("https://h/a/b?w=1"), (Some("/a/b"), "w=1"));
        assert_eq!(split("https://h"), (Some(""), ""));
        assert_eq!(split("w=1"), (None, "w=1"));
    }
}
