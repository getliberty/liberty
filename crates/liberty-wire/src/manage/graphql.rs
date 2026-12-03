//! GraphQL API deploy, validate, list, undeploy and execution wire bodies.

use std::fmt;
use std::str::FromStr;

use liberty_core::{
    BreakingChangeType, DangerousChangeType, DatasetName, GraphqlTag, ProjectId, Timestamp,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use serde_json::value::RawValue;

/// Response header carrying the deployed GraphQL API's generation (`gen3`).
pub const HEADER_GRAPHQL_GENERATION: &str = "x-sanity-graphql-generation";

/// Response header carrying whether the deployed GraphQL API enabled playground.
pub const HEADER_GRAPHQL_PLAYGROUND: &str = "x-sanity-graphql-playground";

/// Deployed GraphQL API schema generation (`gen3` is the generation Liberty serves).
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    Hash,
    Serialize,
    Deserialize,
    strum::Display,
    strum::IntoStaticStr,
)]
#[serde(rename_all = "lowercase")]
#[strum(serialize_all = "lowercase")]
pub enum GraphqlGeneration {
    /// Sanity GraphQL generation 3 (`"gen3"`).
    Gen3,
}

impl GraphqlGeneration {
    /// Wire text (`"gen3"`).
    pub fn as_str(self) -> &'static str {
        self.into()
    }
}

/// An unrecognized GraphQL API schema generation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnknownGraphqlGeneration(pub String);

impl fmt::Display for UnknownGraphqlGeneration {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "unknown GraphQL generation {:?}: expected \"gen3\"",
            self.0
        )
    }
}

impl std::error::Error for UnknownGraphqlGeneration {}

impl FromStr for GraphqlGeneration {
    type Err = UnknownGraphqlGeneration;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        match text {
            "gen3" => Ok(Self::Gen3),
            other => Err(UnknownGraphqlGeneration(other.to_owned())),
        }
    }
}

/// One deployed GraphQL API returned by `GET /v{version}/apis/graphql`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GraphqlApiEntry {
    /// Project id.
    pub project_id: ProjectId,
    /// Dataset name.
    pub dataset: DatasetName,
    /// GraphQL API tag (`default` unless named).
    pub tag: GraphqlTag,
    /// Schema generation (`gen3`).
    pub generation: GraphqlGeneration,
    /// Whether GraphQL Playground is enabled.
    pub playground_enabled: bool,
    /// RFC 3339 timestamp when first deployed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created_at: Option<Timestamp>,
    /// RFC 3339 timestamp when last updated.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<Timestamp>,
}

/// Request body for `PUT /v{version}/apis/graphql/{dataset}/{tag}` and
/// `POST /v{version}/apis/graphql/{dataset}/{tag}/validate`.
///
/// Unknown fields are accepted for forward compatibility with newer Sanity CLI
/// releases.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GraphqlDeployRequest {
    /// Whether to enable GraphQL Playground (stored and echoed on `HEAD`/`GET`).
    #[serde(default)]
    pub enable_playground: bool,
    /// Raw `GeneratedApiSpecification` JSON as sent by `sanity graphql deploy`.
    pub schema: Box<RawValue>,
    /// Optional Sanity CLI flag (nullability is already encoded in `schema`).
    #[serde(default)]
    pub non_null_document_fields: Option<bool>,
}

/// Response body of `PUT /v{version}/apis/graphql/{dataset}/{tag}` (MGMT-R §2.8).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GraphqlDeployResponse {
    /// Relative path to the deployed GraphQL endpoint (e.g. `"/v1/graphql/production/default"`).
    pub location: String,
}

/// A graphql-js `BreakingChangeType` or `DangerousChangeType` reported by
/// `POST /v{version}/apis/graphql/{dataset}/{tag}/validate`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(untagged)]
pub enum GraphqlSchemaChangeKind {
    /// A breaking schema change (`findBreakingChanges`).
    Breaking(BreakingChangeType),
    /// A dangerous schema change (`findDangerousChanges`).
    Dangerous(DangerousChangeType),
}

impl GraphqlSchemaChangeKind {
    /// The graphql-js `SCREAMING_SNAKE_CASE` wire name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Breaking(kind) => kind.name(),
            Self::Dangerous(kind) => kind.name(),
        }
    }
}

impl fmt::Display for GraphqlSchemaChangeKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One schema change reported by `POST /v{version}/apis/graphql/{dataset}/{tag}/validate`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GraphqlSchemaChange {
    /// graphql-js `BreakingChangeType` or `DangerousChangeType` name.
    #[serde(rename = "type")]
    pub kind: GraphqlSchemaChangeKind,
    /// Human-readable description in graphql-js wording.
    pub description: String,
}

/// Response body of `POST /v{version}/apis/graphql/{dataset}/{tag}/validate`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GraphqlValidateResponse {
    /// Whether the proposed specification is valid.
    pub valid: bool,
    /// Validation error message when `valid` is `false`, otherwise `null`.
    pub validation_error: Option<String>,
    /// Breaking changes against the currently deployed schema.
    pub breaking_changes: Vec<GraphqlSchemaChange>,
    /// Dangerous changes against the currently deployed schema.
    pub dangerous_changes: Vec<GraphqlSchemaChange>,
}

/// Request body of `POST /v{version}/graphql/{dataset}/{tag}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GraphqlExecuteRequest {
    /// GraphQL operation document text (`None` when omitted or `null`, answered
    /// with a GraphQL `errors` response).
    #[serde(default)]
    pub query: Option<String>,
    /// Optional operation name when the document contains multiple operations.
    #[serde(default)]
    pub operation_name: Option<String>,
    /// Optional GraphQL variables (`null` or omitted means empty object).
    #[serde(default)]
    pub variables: Option<Value>,
}

/// One entry of a GraphQL response's `errors` array.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GraphqlErrorItem {
    /// Human-readable error message.
    pub message: String,
}

/// Standard GraphQL execution response envelope (`{data?, errors?}`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GraphqlResponse {
    /// Query result data when execution succeeded.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
    /// GraphQL diagnostics when parse, validation, cost check or execution failed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub errors: Vec<GraphqlErrorItem>,
}

impl GraphqlResponse {
    /// A successful GraphQL response carrying `data`.
    pub fn data(data: Value) -> Self {
        Self {
            data: Some(data),
            errors: Vec::new(),
        }
    }

    /// A failed GraphQL response carrying a single error `message`.
    pub fn error(message: impl Into<String>) -> Self {
        Self {
            data: None,
            errors: vec![GraphqlErrorItem {
                message: message.into(),
            }],
        }
    }

    /// A failed GraphQL response carrying one or more error messages.
    pub fn errors(messages: impl IntoIterator<Item = String>) -> Self {
        Self {
            data: None,
            errors: messages
                .into_iter()
                .map(|message| GraphqlErrorItem { message })
                .collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn deploy_request_keeps_schema_text_verbatim_and_ignores_unknown_fields() {
        let raw = r#"{"enablePlayground":true,"nonNullDocumentFields":false,"futureFlag":1,"schema":{"generation":"gen3","queries":[]}}"#;
        let parsed: GraphqlDeployRequest = serde_json::from_str(raw).unwrap();
        assert!(parsed.enable_playground);
        assert_eq!(parsed.non_null_document_fields, Some(false));
        assert_eq!(parsed.schema.get(), r#"{"generation":"gen3","queries":[]}"#);
    }

    #[test]
    fn validate_and_list_and_execute_responses_match_wire_shapes() {
        let entry = GraphqlApiEntry {
            project_id: "p1".parse().unwrap(),
            dataset: "production".parse().unwrap(),
            tag: "default".parse().unwrap(),
            generation: GraphqlGeneration::Gen3,
            playground_enabled: true,
            created_at: Some("2026-01-01T00:00:00Z".parse().unwrap()),
            updated_at: Some("2026-01-02T00:00:00Z".parse().unwrap()),
        };
        let entry_json = json!({
            "projectId": "p1",
            "dataset": "production",
            "tag": "default",
            "generation": "gen3",
            "playgroundEnabled": true,
            "createdAt": "2026-01-01T00:00:00Z",
            "updatedAt": "2026-01-02T00:00:00Z",
        });
        assert_eq!(serde_json::to_value(&entry).unwrap(), entry_json);
        assert_eq!(
            serde_json::from_value::<GraphqlApiEntry>(entry_json).unwrap(),
            entry
        );

        let validate = GraphqlValidateResponse {
            valid: true,
            validation_error: None,
            breaking_changes: vec![GraphqlSchemaChange {
                kind: GraphqlSchemaChangeKind::Breaking(BreakingChangeType::FieldRemoved),
                description: "Post.title was removed.".into(),
            }],
            dangerous_changes: vec![GraphqlSchemaChange {
                kind: GraphqlSchemaChangeKind::Dangerous(DangerousChangeType::ValueAddedToEnum),
                description: "Status.ARCHIVED was added.".into(),
            }],
        };
        let validate_json = json!({
            "valid": true,
            "validationError": null,
            "breakingChanges": [{"type": "FIELD_REMOVED", "description": "Post.title was removed."}],
            "dangerousChanges": [{"type": "VALUE_ADDED_TO_ENUM", "description": "Status.ARCHIVED was added."}],
        });
        assert_eq!(serde_json::to_value(&validate).unwrap(), validate_json);
        assert_eq!(
            serde_json::from_value::<GraphqlValidateResponse>(validate_json).unwrap(),
            validate
        );

        let ok = GraphqlResponse::data(json!({"allPost": []}));
        assert_eq!(
            serde_json::to_value(&ok).unwrap(),
            json!({"data": {"allPost": []}})
        );
        let err = GraphqlResponse::error("depth exceeded");
        assert_eq!(
            serde_json::to_value(&err).unwrap(),
            json!({"errors": [{"message": "depth exceeded"}]})
        );

        let missing_query: GraphqlExecuteRequest =
            serde_json::from_str(r#"{"variables":null}"#).unwrap();
        assert_eq!(missing_query.query, None);
        assert_eq!(missing_query.variables, None);
    }
}
