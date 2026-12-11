//! The ids of a `/data/doc` or history documents request.
//!
//! `getDocuments` sends ids unencoded and joined by `,`; `documentsExists`
//! sends each id `encodeURIComponent`-ed, so `%2C` is a comma *inside* an
//! id. The ids are therefore split on the literal commas of the raw,
//! still percent-encoded path segment, and each part is decoded after.
//!
//! Ids are "not validated beyond UTF-8" (D:doc): invalid UTF-8 is the only
//! 400, with the reference's message. Any other text is a
//! [`RequestedId`]; one outside the document id syntax is never looked up,
//! and the store answers it like every other id (`permission` or
//! `existence`, in request order).

use http::request::Parts;
use liberty_store::RequestedId;

use crate::error::{ApiError, BadRequestKind};
use crate::extract::{decode, from_parts_extractor, raw_param};

/// The route parameter holding the ids.
const IDS_PARAM: &str = "ids";

/// The `{ids}` segment as sent, still percent-encoded (see the module docs).
pub(crate) struct RawIds(pub String);

impl RawIds {
    /// Read from the request's path segments alone (no I/O), so the
    /// extractor's future is ready at once.
    fn from_parts(parts: &Parts) -> Result<Self, ApiError> {
        raw_param(parts, IDS_PARAM).map(|raw| Self(raw.to_owned()))
    }
}

from_parts_extractor!(RawIds, Self::from_parts);

/// The ids of the raw `{ids}` segment, in request order; more than `max`
/// (`RequestLimits::max_doc_ids`) is 400. O(length).
pub(crate) fn ids(segment: &str, max: usize) -> Result<Vec<RequestedId>, ApiError> {
    let count = segment.split(',').count();
    if count > max {
        return Err(invalid(format!(
            "Too many document ids: {count}, at most {max} per request"
        )));
    }
    segment
        .split(',')
        .map(|raw| {
            decode(raw)
                .map(|text| RequestedId::parse(&text))
                .map_err(|error| invalid(format!("invalid UTF-8 in ID: {raw:?}: {error}")))
        })
        .collect()
}

fn invalid(description: String) -> ApiError {
    ApiError::BadRequest {
        kind: BadRequestKind::Validation,
        description,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(segment: &str) -> Vec<String> {
        ids(segment, 10)
            .unwrap()
            .iter()
            .map(|id| id.text().into_owned())
            .collect()
    }

    #[test]
    fn splits_raw_commas_then_decodes_each_part() {
        assert_eq!(texts("a,drafts.a"), ["a", "drafts.a"]);
        assert_eq!(texts("a%2Db,c"), ["a-b", "c"]);
        // `%2C` is a comma inside one id, not a separator.
        assert_eq!(
            ids("a%2cb", 10).unwrap(),
            [RequestedId::Unnamable("a,b".to_owned())]
        );
    }

    #[test]
    fn ids_outside_the_syntax_are_kept_in_order() {
        assert_eq!(texts("-x,a,,a..b,-x"), ["-x", "a", "", "a..b", "-x"]);
    }

    #[test]
    fn refuses_invalid_utf8_with_the_reference_message() {
        match ids("a,%FF", 10) {
            Err(ApiError::BadRequest { description, .. }) => {
                assert!(
                    description.starts_with("invalid UTF-8 in ID"),
                    "{description}"
                );
            }
            other => panic!("expected a 400, got {other:?}"),
        }
    }

    #[test]
    fn the_id_count_is_capped() {
        assert_eq!(texts("a,b"), ["a", "b"]);
        match ids("a,b,c", 2) {
            Err(ApiError::BadRequest { description, .. }) => {
                assert!(description.contains("at most 2"), "{description}");
            }
            other => panic!("expected a 400, got {other:?}"),
        }
    }
}
