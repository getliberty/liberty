//! `GET /v{v}/data/references/{dataset}/documents/{id}/to`: URL parameters and
//! response shape (Studio `useReferringDocuments.ts`).

use std::num::NonZeroUsize;

use liberty_core::{DatasetName, DocumentId, ProjectId, RequestLimits};
use serde::{Deserialize, Serialize};

use crate::data::param::ParamError;
use crate::data::param::scalar::{Bare, UnknownNames, flag, once, typed};

/// Parsed URL query parameters of `GET /data/references/{dataset}/documents/{id}/to`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct IncomingReferencesParams {
    /// `excludeInternalReferences`: omit references originating from the same
    /// dataset when `true`.
    pub exclude_internal_references: bool,
    /// `excludePaths`: omit the `paths` field on each reference item when `true`.
    pub exclude_paths: bool,
    /// `limit`: maximum items in `references` (bounded by
    /// [`RequestLimits::MAX_INCOMING_REFERENCES`]).
    pub limit: Option<NonZeroUsize>,
    /// `tag`: optional client request tag (at most once).
    pub tag: Option<String>,
}

fn parse_limit(value: &str) -> Result<NonZeroUsize, ParamError> {
    let max = RequestLimits::MAX_INCOMING_REFERENCES.get();
    let count: usize = typed("limit", value)?;
    NonZeroUsize::new(count)
        .filter(|count| count.get() <= max)
        .ok_or(ParamError::OutOfRange {
            name: "limit",
            min: 1,
            max,
        })
}

impl IncomingReferencesParams {
    /// Parses the URL query string's `(name, value)` pairs, in order.
    pub fn parse(pairs: &[(String, String)]) -> Result<Self, ParamError> {
        let mut parsed = Self::default();
        let mut exclude_internal = None;
        let mut exclude_paths = None;
        let mut unknown = UnknownNames::default();
        for (name, value) in pairs {
            match name.as_str() {
                "excludeInternalReferences" => {
                    let parsed_flag = flag("excludeInternalReferences", value, Bare::True)?;
                    once(
                        &mut exclude_internal,
                        "excludeInternalReferences",
                        parsed_flag,
                    )?;
                }
                "excludePaths" => {
                    let parsed_flag = flag("excludePaths", value, Bare::True)?;
                    once(&mut exclude_paths, "excludePaths", parsed_flag)?;
                }
                "limit" => once(&mut parsed.limit, "limit", parse_limit(value)?)?,
                "tag" => once(&mut parsed.tag, "tag", value.clone())?,
                _ => unknown.push(name),
            }
        }
        unknown.refuse()?;
        parsed.exclude_internal_references = exclude_internal == Some(true);
        parsed.exclude_paths = exclude_paths == Some(true);
        Ok(parsed)
    }
}

/// Response body of `GET /data/references/{dataset}/documents/{id}/to`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IncomingReferencesResponse {
    /// Total number of readable documents referencing the target document.
    pub total_count: usize,
    /// Referring documents (up to `limit`).
    pub references: Vec<IncomingReference>,
}

/// One referring document returned by `GET /data/references/{dataset}/documents/{id}/to`
/// (`S/structure/components/confirmDeleteDialog/useReferringDocuments.ts`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IncomingReference {
    /// Project owning the referring document.
    pub project_id: ProjectId,
    /// Dataset containing the referring document.
    pub dataset_name: DatasetName,
    /// Document id of the referring document.
    pub document_id: DocumentId,
    /// Paths inside the referring document pointing at the target, omitted when
    /// `excludePaths=true`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paths: Option<Vec<String>>,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn parse(list: &[(&str, &str)]) -> Result<IncomingReferencesParams, ParamError> {
        let pairs: Vec<_> = list
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        IncomingReferencesParams::parse(&pairs)
    }

    #[test]
    fn parses_studio_query_params() {
        let parsed = parse(&[
            ("excludeInternalReferences", "true"),
            ("excludePaths", "true"),
            ("tag", "use-referring-documents.external"),
        ])
        .unwrap();
        assert_eq!(
            parsed,
            IncomingReferencesParams {
                exclude_internal_references: true,
                exclude_paths: true,
                limit: None,
                tag: Some("use-referring-documents.external".into()),
            }
        );
    }

    #[test]
    fn refuses_out_of_range_limit_and_unknown_params() {
        assert!(matches!(
            parse(&[("limit", "0")]),
            Err(ParamError::OutOfRange { .. })
        ));
        assert!(matches!(
            parse(&[("limit", "101")]),
            Err(ParamError::OutOfRange { .. })
        ));
        assert_eq!(
            parse(&[("bogus", "1")]),
            Err(ParamError::Unknown(vec!["bogus".into()]))
        );
    }

    #[test]
    fn studio_response_round_trips_with_and_without_paths() {
        let without_paths = json!({
            "totalCount": 1,
            "references": [
                {
                    "projectId": "p1",
                    "datasetName": "d2",
                    "documentId": "ref-doc"
                }
            ]
        });
        let parsed: IncomingReferencesResponse =
            serde_json::from_value(without_paths.clone()).unwrap();
        assert_eq!(parsed.references[0].paths, None);
        assert_eq!(serde_json::to_value(&parsed).unwrap(), without_paths);

        let with_paths = json!({
            "totalCount": 1,
            "references": [
                {
                    "projectId": "p1",
                    "datasetName": "d2",
                    "documentId": "ref-doc",
                    "paths": ["related", "items[0].ref"]
                }
            ]
        });
        let parsed: IncomingReferencesResponse =
            serde_json::from_value(with_paths.clone()).unwrap();
        assert_eq!(
            parsed.references[0].paths.as_deref(),
            Some(&["related".to_owned(), "items[0].ref".to_owned()][..])
        );
        assert_eq!(serde_json::to_value(&parsed).unwrap(), with_paths);
    }
}
