//! `GET /v{v}/data/history/{dataset}/events/documents/{id}` URL
//! parameters (their limits are OQ-16).

use std::num::NonZeroUsize;

use crate::data::param::ParamError;
use crate::data::param::scalar::{once, parse_known, typed};

/// The largest `limit` the hosted API accepts (fixture `history-events`).
const MAX_LIMIT: usize = 100;

/// The parsed URL parameters of an events request.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct EventsParams {
    /// `limit`: the page size (Studio sends 100 or 10).
    pub limit: Option<NonZeroUsize>,
    /// `nextCursor`: the previous page's cursor (`""`: the first page).
    pub next_cursor: Option<String>,
    /// `tag` (at most once).
    pub tag: Option<String>,
}

/// `limit` as a count in `1..=MAX_LIMIT`.
fn limit(value: &str) -> Result<NonZeroUsize, ParamError> {
    let count: usize = typed("limit", value)?;
    NonZeroUsize::new(count)
        .filter(|count| count.get() <= MAX_LIMIT)
        .ok_or(ParamError::OutOfRange {
            name: "limit",
            min: 1,
            max: MAX_LIMIT,
        })
}

impl EventsParams {
    /// Parses the URL query string's `(name, value)` pairs, in order.
    pub fn parse(pairs: &[(String, String)]) -> Result<Self, ParamError> {
        let mut parsed = parse_known(pairs, |parsed: &mut Self, name, value| {
            match name {
                "limit" => once(&mut parsed.limit, "limit", limit(value)?)?,
                "nextCursor" => once(&mut parsed.next_cursor, "nextCursor", value.to_owned())?,
                "tag" => once(&mut parsed.tag, "tag", value.to_owned())?,
                _ => return Ok(false),
            }
            Ok(true)
        })?;
        parsed.next_cursor = parsed.next_cursor.filter(|cursor| !cursor.is_empty());
        Ok(parsed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(list: &[(&str, &str)]) -> Result<EventsParams, ParamError> {
        let pairs: Vec<_> = list
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect();
        EventsParams::parse(&pairs)
    }

    #[test]
    fn limit_must_be_between_1_and_100() {
        for refused in ["0", "101", "100000"] {
            let error = parse(&[("limit", refused)]).unwrap_err();
            assert!(matches!(error, ParamError::OutOfRange { .. }), "{refused}");
            assert_eq!(error.to_string(), "limit must be between 1 and 100");
        }
        assert_eq!(
            parse(&[("limit", "1")]).unwrap().limit,
            NonZeroUsize::new(1)
        );
        assert_eq!(
            parse(&[("limit", "100")]).unwrap().limit,
            NonZeroUsize::new(100)
        );
    }

    #[test]
    fn parses_what_studio_sends() {
        let first = parse(&[
            ("tag", "sanity.studio.get-document-events"),
            ("limit", "100"),
        ]);
        assert_eq!(first.unwrap().limit, NonZeroUsize::new(100));
        let next = parse(&[("limit", "100"), ("nextCursor", "42")]).unwrap();
        assert_eq!(next.next_cursor.as_deref(), Some("42"));
        assert_eq!(parse(&[("nextCursor", "")]).unwrap().next_cursor, None);
        assert!(matches!(
            parse(&[("limit", "x")]),
            Err(ParamError::Invalid { .. })
        ));
    }
}
