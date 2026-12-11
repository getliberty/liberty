//! The URL query string as decoded `(name, value)` pairs, in request order
//! with repeated names kept (`form_urlencoded`, as browsers encode it).
//! Endpoints parse these into their `liberty_wire` parameter structs;
//! `axum::extract::Query` would lose order, repeats and bare names.

use http::request::Parts;

use super::from_parts_extractor;

/// The decoded query string. A bare `?name` is `(name, "")`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct RawQuery(pub Vec<(String, String)>);

impl RawQuery {
    /// Decodes `query` (the part after `?`, without it).
    pub(crate) fn parse(query: &str) -> Self {
        Self(
            form_urlencoded::parse(query.as_bytes())
                .map(|(name, value)| (name.into_owned(), value.into_owned()))
                .collect(),
        )
    }

    /// The request's query string; none is no parameters, not a failure.
    pub(crate) fn from_parts(parts: &Parts) -> Self {
        match parts.uri.query() {
            Some(query) => Self::parse(query),
            None => Self::default(),
        }
    }
}

from_parts_extractor!(RawQuery, |parts| Ok(Self::from_parts(parts)));

#[cfg(test)]
mod tests {
    use super::RawQuery;

    fn pairs(query: &str) -> Vec<(String, String)> {
        RawQuery::parse(query).0
    }

    #[test]
    fn keeps_order_repeats_and_bare_names() {
        assert_eq!(
            pairs("tag=a&x&tag=b&%24id=%22a%2Cb%22"),
            [("tag", "a"), ("x", ""), ("tag", "b"), ("$id", "\"a,b\"")]
                .map(|(name, value)| (name.to_owned(), value.to_owned()))
        );
        assert_eq!(pairs("q=a+b"), [("q".to_owned(), "a b".to_owned())]);
        assert_eq!(pairs("").len(), 0);
    }
}
