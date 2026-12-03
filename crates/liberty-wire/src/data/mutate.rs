//! `POST /v{v}/data/mutate/{dataset}`.
//!
//! The mutations themselves are a type parameter: `liberty-mutate` owns
//! their typed form, this crate only the envelope around them.

use liberty_core::{DocumentId, TransactionId};
use serde::{Deserialize, Serialize};

use crate::data::param::ParamError;
use crate::data::param::scalar::{Bare, UnknownNames, choice, flag, once};

/// The URL query parameters of a mutate request.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[expect(
    clippy::struct_excessive_bools,
    reason = "mirrors Sanity's independent boolean query flags one to one"
)]
pub struct MutateParams {
    /// Include `results[].id`.
    pub return_ids: bool,
    /// Include `results[].document`.
    pub return_documents: bool,
    /// When to answer, relative to indexing.
    pub visibility: Visibility,
    /// Validate and report, commit nothing.
    pub dry_run: bool,
    /// Give keyless object array items a random `_key`.
    pub auto_generate_array_keys: bool,
    /// Treat cross-dataset references as weak. Only the client's spelling:
    /// the hosted API refuses the docs' `…ReferencesValidation` (OQ-2).
    pub skip_cross_dataset_reference_validation: bool,
    /// A transaction id given in the URL instead of the body (OQ-4).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transaction_id: Option<TransactionId>,
    /// Free-form request tag; logged, no semantics.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
}

/// The values `visibility` accepts, in [`Visibility`] order.
const VISIBILITY: &[&str] = &["sync", "async", "deferred"];

impl MutateParams {
    /// Parses the URL query string's `(name, value)` pairs, in order. Each
    /// parameter is allowed once; names the endpoint does not know are
    /// refused, as the hosted API refuses them (oracle
    /// `mutate-results-and-options`, OQ-2).
    pub fn parse(pairs: &[(String, String)]) -> Result<Self, ParamError> {
        let mut return_ids = None;
        let mut return_documents = None;
        let mut visibility = None;
        let mut dry_run = None;
        let mut array_keys = None;
        let mut skip_cross_dataset = None;
        let mut transaction_id = None;
        let mut tag = None;
        let mut unknown = UnknownNames::default();
        for (name, value) in pairs {
            let flag = |name| flag(name, value, Bare::NotBoolean);
            match name.as_str() {
                "returnIds" => once(&mut return_ids, "returnIds", flag("returnIds")?)?,
                "returnDocuments" => {
                    once(
                        &mut return_documents,
                        "returnDocuments",
                        flag("returnDocuments")?,
                    )?;
                }
                "visibility" => once(&mut visibility, "visibility", Visibility::parse(value)?)?,
                "dryRun" => once(&mut dry_run, "dryRun", flag("dryRun")?)?,
                "autoGenerateArrayKeys" => {
                    let value = flag("autoGenerateArrayKeys")?;
                    once(&mut array_keys, "autoGenerateArrayKeys", value)?;
                }
                "skipCrossDatasetReferenceValidation" => {
                    let value = flag("skipCrossDatasetReferenceValidation")?;
                    once(
                        &mut skip_cross_dataset,
                        "skipCrossDatasetReferenceValidation",
                        value,
                    )?;
                }
                "transactionId" => {
                    once(&mut transaction_id, "transactionId", transaction(value)?)?;
                }
                "tag" => once(&mut tag, "tag", value.clone())?,
                _ => unknown.push(name),
            }
        }
        unknown.refuse()?;
        Ok(Self {
            return_ids: return_ids == Some(true),
            return_documents: return_documents == Some(true),
            visibility: visibility.unwrap_or_default(),
            dry_run: dry_run == Some(true),
            auto_generate_array_keys: array_keys == Some(true),
            skip_cross_dataset_reference_validation: skip_cross_dataset == Some(true),
            transaction_id,
            tag,
        })
    }
}

/// A URL `transactionId`, typed.
fn transaction(value: &str) -> Result<TransactionId, ParamError> {
    value.parse().map_err(|error| ParamError::Invalid {
        name: "transactionId",
        value: value.to_owned(),
        reason: format!("{error}"),
    })
}

impl Visibility {
    /// A URL `visibility` value.
    fn parse(value: &str) -> Result<Self, ParamError> {
        Ok(match choice("visibility", value, VISIBILITY)? {
            0 => Self::Sync,
            1 => Self::Async,
            _ => Self::Deferred,
        })
    }
}

/// When a mutate request is answered.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Visibility {
    /// Once the change is queryable.
    #[default]
    Sync,
    /// On commit; queries may briefly lag.
    Async,
    /// Bypass real-time indexing (bulk imports).
    Deferred,
}

/// The body of a mutate request: one atomic transaction.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MutateRequest<M = serde_json::Value> {
    /// The mutations, applied in order.
    pub mutations: Vec<M>,
    /// The client's transaction id; generated when absent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transaction_id: Option<TransactionId>,
    /// Validate without committing. Clients may send it in the body or as
    /// the `dryRun` URL parameter; either one makes the request a dry run
    /// (see [`MutateRequest::is_dry_run`]).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub dry_run: bool,
}

impl<M> MutateRequest<M> {
    /// Whether this request is a dry run: the body flag OR the URL flag.
    pub fn is_dry_run(&self, params: &MutateParams) -> bool {
        self.dry_run || params.dry_run
    }
}

/// A successful mutate response.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MutateResponse<D = serde_json::Value> {
    /// The transaction id: also the new `_rev` of every document written.
    pub transaction_id: TransactionId,
    /// One entry per affected document.
    pub results: Vec<MutationResult<D>>,
}

/// What one mutation did to one document.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MutationResult<D = serde_json::Value> {
    /// The document id, with `returnIds=true`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<DocumentId>,
    /// What happened to the document.
    pub operation: Operation,
    /// The document after the mutation (before it, for a delete), with
    /// `returnDocuments=true`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub document: Option<D>,
}

/// What happened to a document.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Operation {
    /// It was created.
    Create,
    /// It was changed.
    Update,
    /// It was deleted.
    Delete,
    /// Nothing changed (`createIfNotExists` on an existing document).
    None,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn request_keeps_mutations_opaque() {
        let wire = json!({"mutations": [{"create": {"_type": "a"}}], "transactionId": "tx1"});
        let request: MutateRequest = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(request.mutations.len(), 1);
        assert_eq!(serde_json::to_value(&request).unwrap(), wire);
    }

    #[test]
    fn dry_run_is_the_body_flag_or_the_url_flag() {
        let url = |dry_run: bool| MutateParams {
            dry_run,
            ..MutateParams::default()
        };
        let plain: MutateRequest = serde_json::from_value(json!({"mutations": []})).unwrap();
        let body: MutateRequest =
            serde_json::from_value(json!({"mutations": [], "dryRun": true})).unwrap();
        assert!(!plain.dry_run);
        assert!(body.dry_run);
        assert!(!plain.is_dry_run(&url(false)));
        assert!(plain.is_dry_run(&url(true)));
        assert!(body.is_dry_run(&url(false)));
        assert!(body.is_dry_run(&url(true)));
        assert_eq!(
            serde_json::to_value(&body).unwrap(),
            json!({"mutations": [], "dryRun": true})
        );
    }

    #[test]
    fn response_matches_the_documented_shape() {
        let wire = json!({
            "transactionId": "abc123",
            "results": [{"id": "abc123", "operation": "create", "document": {"_id": "abc123"}}],
        });
        let response: MutateResponse = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(response.results[0].operation, Operation::Create);
        assert_eq!(serde_json::to_value(&response).unwrap(), wire);
    }

    /// Studio's teardown deletes by a query that usually matches nothing
    /// and still needs `{transactionId, results: []}` (case map (b) rank 1).
    #[test]
    fn a_delete_that_matched_nothing_still_has_both_keys() {
        let response: MutateResponse = MutateResponse {
            transaction_id: "tx1".parse().unwrap(),
            results: Vec::new(),
        };
        assert_eq!(
            serde_json::to_value(&response).unwrap(),
            json!({"transactionId": "tx1", "results": []})
        );
    }

    fn parse(list: &[(&str, &str)]) -> Result<MutateParams, ParamError> {
        let pairs: Vec<_> = list
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect();
        MutateParams::parse(&pairs)
    }

    /// The exact query `@sanity/client` sends for a teardown delete, plus
    /// every optional flag.
    #[test]
    fn parses_every_parameter() {
        assert_eq!(parse(&[]), Ok(MutateParams::default()));
        let parsed = parse(&[
            ("tag", "t"),
            ("returnIds", "true"),
            ("returnDocuments", "true"),
            ("visibility", "async"),
            ("dryRun", "true"),
            ("autoGenerateArrayKeys", "true"),
            ("skipCrossDatasetReferenceValidation", "true"),
            ("transactionId", "tx1"),
        ])
        .unwrap();
        assert_eq!(
            parsed,
            MutateParams {
                return_ids: true,
                return_documents: true,
                visibility: Visibility::Async,
                dry_run: true,
                auto_generate_array_keys: true,
                skip_cross_dataset_reference_validation: true,
                transaction_id: Some("tx1".parse().unwrap()),
                tag: Some("t".into()),
            }
        );
        assert_eq!(
            parse(&[("visibility", "deferred")]).unwrap().visibility,
            Visibility::Deferred
        );
    }

    /// Oracle `mutate-results-and-options` (OQ-2): the docs' spelling of
    /// the cross-dataset flag is an unknown parameter, like any other.
    #[test]
    fn unknown_names_are_refused() {
        assert_eq!(
            parse(&[
                ("skipCrossDatasetReferencesValidation", "true"),
                ("perspective", "raw")
            ]),
            Err(ParamError::Unknown(vec![
                "skipCrossDatasetReferencesValidation".into(),
                "perspective".into()
            ]))
        );
    }

    #[test]
    fn values_are_typed_and_used_once() {
        assert!(matches!(
            parse(&[("dryRun", "yes")]),
            Err(ParamError::NotBoolean { name: "dryRun", .. })
        ));
        assert!(matches!(
            parse(&[("returnIds", "")]),
            Err(ParamError::NotBoolean {
                name: "returnIds",
                ..
            })
        ));
        assert_eq!(
            parse(&[("returnIds", "true"), ("returnIds", "false")]),
            Err(ParamError::Repeated { name: "returnIds" })
        );
        assert!(matches!(
            parse(&[("visibility", "eventual")]),
            Err(ParamError::InvalidChoice {
                name: "visibility",
                ..
            })
        ));
        assert!(matches!(
            parse(&[("transactionId", "")]),
            Err(ParamError::Invalid {
                name: "transactionId",
                ..
            })
        ));
    }
}
