//! `graphql.validate`: what deploying a specification at a live dataset
//! and tag would change. A missing dataset is the dataset target's
//! `NotFound`. A specification that cannot be served is the
//! typed outcome `Validation::Invalid` (the wire answers it with a body,
//! not an error); a valid one is diffed against the API deployed there
//! (graphql-js `findBreakingChanges` / `findDangerousChanges`, ported in
//! `liberty-graphql`), or changes nothing when none is. The deployed
//! specification is built again under the default limits: it was valid
//! when it was deployed. Diffing is CPU work bounded by the limits a
//! specification was built under.

use liberty_core::GraphqlLimits;
use liberty_graphql::{Change as SchemaDiff, SchemaChanges, diff};
use liberty_store::{ManageCatalog, StoreError};
use liberty_wire::manage::graphql::GraphqlSchemaChangeKind;

use super::{SchemaChange, Specification, Validate, Validation, scope_of};
use crate::audit::Subject;
use crate::error::Result;
use crate::service::{Call, ManageTx, ReadCommand};

/// An invalid specification is an answer, not a refusal.
impl ReadCommand for Validate {
    fn reads(&self) -> Subject {
        Subject::Graphql(self.tag.clone())
    }

    async fn read(self, call: &Call<'_>, tx: &mut ManageTx) -> Result<Validation> {
        // The dataset first: a missing one is `NotFound`, valid
        // specification or not.
        let scope = scope_of(&self.project, &self.dataset);
        let deployed =
            ManageCatalog::graphql_api(tx.conn(), call.scope(), &scope, &self.tag).await?;
        let proposed = match self.schema.schema() {
            Ok(schema) => schema,
            Err(error) => {
                return Ok(Validation::Invalid {
                    error: error.to_string(),
                });
            }
        };
        let Some(deployed) = deployed else {
            return Ok(valid(SchemaChanges::default()));
        };
        let current = Specification::compile(deployed.spec, &GraphqlLimits::DEFAULT);
        let current = current
            .schema()
            .map_err(|error| StoreError::InvalidStoredValue {
                column: "graphql_apis.spec",
                value: format!("{}/{}", self.dataset, self.tag),
                reason: error.to_string(),
            })?;
        Ok(valid(diff(current, proposed)))
    }
}

fn valid(changes: SchemaChanges) -> Validation {
    Validation::Valid {
        breaking: map_changes(changes.breaking, GraphqlSchemaChangeKind::Breaking),
        dangerous: map_changes(changes.dangerous, GraphqlSchemaChangeKind::Dangerous),
    }
}

fn map_changes<K: Copy>(
    changes: Vec<SchemaDiff<K>>,
    kind: fn(K) -> GraphqlSchemaChangeKind,
) -> Vec<SchemaChange> {
    changes
        .into_iter()
        .map(|change| SchemaChange {
            kind: kind(change.kind),
            description: change.description,
        })
        .collect()
}
