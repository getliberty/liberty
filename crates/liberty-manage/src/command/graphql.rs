//! Deployed GraphQL APIs (`graphql.*`; task MG3): the inputs, outputs and
//! listing here, the specification a deploy carries in `spec`, the
//! changes in one file each (`validate`, `deploy`, `undeploy`). Their
//! inputs carry what Sanity's HTTP routes accept, so those routes run these
//! commands (`liberty-api`'s HTTP adapter). A specification is checked
//! once, when it is built ([`Specification`]); a deploy stores it as sent.
//! Audit rows hold the dataset, the tag and the playground flag only,
//! never the specification. Human review: tenant scope and the undeploy.

mod deploy;
mod spec;
mod undeploy;
mod validate;

use liberty_core::{DatasetName, DatasetScope, GraphqlTag, ProjectId, rfc3339};
use liberty_store::{GraphqlApiRow, ManageCatalog, StoreError};
use liberty_wire::manage::graphql::GraphqlSchemaChangeKind;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub use spec::Specification;

use crate::audit::Fields;
use crate::service::{Call, ManageTx, ReadCommand};

/// The one API generation Liberty deploys and serves (plan Q19).
const GENERATION: &str = "gen3";

/// `graphql.list`: the deployed APIs of a project.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct List {
    /// The project.
    pub project: ProjectId,
}

/// `graphql.validate`: check a specification and compare it with the one
/// deployed at its dataset and tag.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Validate {
    /// The project.
    pub project: ProjectId,
    /// The dataset.
    pub dataset: DatasetName,
    /// The API tag (`default` unless named).
    pub tag: GraphqlTag,
    /// The specification `sanity graphql deploy` generates.
    pub schema: Specification,
}

/// `graphql.deploy`: deploy a specification, or replace the deployed one.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Deploy {
    /// The project.
    pub project: ProjectId,
    /// The dataset.
    pub dataset: DatasetName,
    /// The API tag (`default` unless named).
    pub tag: GraphqlTag,
    /// Whether the API serves a GraphQL playground. Defaults to `false`.
    #[serde(default)]
    pub enable_playground: bool,
    /// The specification `sanity graphql deploy` generates; it must be valid.
    pub schema: Specification,
}

/// `graphql.undeploy`: remove a deployed API.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Undeploy {
    /// The project.
    pub project: ProjectId,
    /// The dataset.
    pub dataset: DatasetName,
    /// The API tag (`default` unless named).
    pub tag: GraphqlTag,
}

/// A deployed API, without its specification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Api {
    /// The dataset it serves.
    pub dataset: DatasetName,
    /// Its tag.
    pub tag: GraphqlTag,
    /// The generation it was deployed with (`gen3`).
    pub generation: String,
    /// Whether it serves a GraphQL playground.
    pub playground_enabled: bool,
    /// When it was first deployed (RFC 3339).
    #[schemars(extend("format" = "date-time"))]
    pub created_at: String,
    /// When it was last deployed (RFC 3339).
    #[schemars(extend("format" = "date-time"))]
    pub updated_at: String,
}

impl TryFrom<GraphqlApiRow> for Api {
    type Error = StoreError;

    fn try_from(row: GraphqlApiRow) -> Result<Self, StoreError> {
        let spell = |column, at| {
            rfc3339(at).map_err(|error| StoreError::InvalidStoredValue {
                column,
                value: format!("{}/{}", row.dataset, row.tag),
                reason: error.to_string(),
            })
        };
        Ok(Self {
            created_at: spell("graphql_apis.created_at", row.created_at)?,
            updated_at: spell("graphql_apis.updated_at", row.updated_at)?,
            dataset: row.dataset,
            tag: row.tag,
            generation: row.generation,
            playground_enabled: row.playground_enabled,
        })
    }
}

/// What `graphql.validate` found: why the specification cannot be
/// deployed, or how it changes the deployed API (no change when none is
/// deployed).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", tag = "outcome")]
pub enum Validation {
    /// The specification is not one Liberty can serve.
    Invalid {
        /// Why, as `sanity graphql deploy` prints it.
        error: String,
    },
    /// The specification can be deployed.
    Valid {
        /// Changes that break existing queries (graphql-js
        /// `findBreakingChanges`).
        breaking: Vec<SchemaChange>,
        /// Changes that may change what existing queries answer (graphql-js
        /// `findDangerousChanges`).
        dangerous: Vec<SchemaChange>,
    },
}

/// One change between the deployed schema and a proposed one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
pub struct SchemaChange {
    /// The graphql-js change type (`FIELD_REMOVED`, `VALUE_ADDED_TO_ENUM`, …).
    #[serde(rename = "type")]
    #[schemars(with = "String")]
    pub kind: GraphqlSchemaChangeKind,
    /// graphql-js's description, word for word.
    pub description: String,
}

/// The scope of `dataset` in `project`.
fn scope_of(project: &ProjectId, dataset: &DatasetName) -> DatasetScope {
    DatasetScope {
        project: project.clone(),
        dataset: dataset.clone(),
    }
}

/// The audit fields of an API: its dataset and tag.
fn located(dataset: &DatasetName, tag: &GraphqlTag) -> Fields {
    Fields::new().with("dataset", dataset).with("tag", tag)
}

impl ReadCommand for List {
    async fn read(self, call: &Call<'_>, tx: &mut ManageTx) -> crate::Result<Self::Output> {
        ManageCatalog::graphql_apis(tx.conn(), call.scope(), &self.project)
            .await?
            .into_iter()
            .map(|api| Api::try_from(api).map_err(Into::into))
            .collect()
    }
}
