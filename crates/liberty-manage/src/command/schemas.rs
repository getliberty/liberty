//! Read-only discovery of deployed workspace schemas.

use liberty_core::{DatasetName, DatasetScope, DocumentId, ProjectId};
use liberty_store::{ManageCatalog, ManifestHeader, StoreError};
use schemars::JsonSchema;
use serde::de::{Error as _, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer as _, Serialize};
use serde_json::Value;
use serde_json::value::RawValue;
use std::borrow::Cow;
use std::fmt;

use crate::service::{Call, ManageTx, ReadCommand};

/// List deployed workspace schemas in a dataset. Use an id with `schema_get`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct List {
    /// The project.
    pub project: ProjectId,
    /// The dataset.
    pub dataset: DatasetName,
}

/// Read a deployed workspace schema by id. Specify typeName for a large
/// manifest to return only declarations with that exact name.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Get {
    /// The project.
    pub project: ProjectId,
    /// The dataset.
    pub dataset: DatasetName,
    /// A deployment id from `schema_list`.
    #[schemars(with = "String")]
    pub id: DocumentId,
    /// Optional declaration name.
    pub type_name: Option<String>,
}

/// The identity and format of a deployment.
#[derive(Debug, Serialize, JsonSchema)]
pub struct Summary {
    /// Unique deployment id in this dataset.
    #[schemars(with = "String")]
    pub id: DocumentId,
    /// Original workspace name.
    pub workspace: String,
    /// Optional deployment tag.
    pub tag: Option<String>,
    /// Manifest format version.
    pub version: String,
}

impl From<ManifestHeader> for Summary {
    fn from(row: ManifestHeader) -> Self {
        Self {
            id: row.id,
            workspace: row.name,
            tag: row.tag,
            version: row.version,
        }
    }
}

/// A deployment and the selected declarations in their original order.
#[derive(Debug, Serialize, JsonSchema)]
pub struct Retrieved {
    /// Deployment identity.
    #[serde(flatten)]
    pub summary: Summary,
    /// Schema declarations, including custom metadata.
    pub schema: Vec<Value>,
}

impl ReadCommand for List {
    async fn read(self, call: &Call<'_>, tx: &mut ManageTx) -> crate::Result<Self::Output> {
        let scope = DatasetScope {
            project: self.project,
            dataset: self.dataset,
        };
        let rows = ManageCatalog::schema_summaries(tx.conn(), call.scope(), &scope).await?;
        Ok(rows.into_iter().map(Summary::from).collect())
    }
}

impl ReadCommand for Get {
    async fn read(self, call: &Call<'_>, tx: &mut ManageTx) -> crate::Result<Self::Output> {
        let scope = DatasetScope {
            project: self.project,
            dataset: self.dataset,
        };
        let Some((header, body)) =
            ManageCatalog::workspace_manifest(tx.conn(), call.scope(), &scope, &self.id).await?
        else {
            return Ok(None);
        };
        let schema = declarations(&body, self.type_name.as_deref()).map_err(|error| {
            StoreError::InvalidStoredValue {
                column: "workspace_schemas.manifest",
                value: header.id.to_string(),
                reason: error.to_string(),
            }
        })?;
        Ok(Some(Retrieved {
            summary: header.into(),
            schema,
        }))
    }
}

/// Keep the single-pass decode for a complete schema. A filtered read
/// scans O(manifest bytes) with memory for the matches and parser scratch.
fn declarations(body: &str, name: Option<&str>) -> serde_json::Result<Vec<Value>> {
    let Some(name) = name else {
        return serde_json::from_str(body);
    };
    let mut input = serde_json::Deserializer::from_str(body);
    let matches = input.deserialize_seq(NamedDeclarations(name))?;
    input.end()?;
    Ok(matches)
}

struct NamedDeclarations<'a>(&'a str);

#[derive(Deserialize)]
struct Identity<'a> {
    #[serde(borrow)]
    name: Cow<'a, str>,
}

impl<'de> Visitor<'de> for NamedDeclarations<'_> {
    type Value = Vec<Value>;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("an array of schema declarations")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut entries: A) -> Result<Self::Value, A::Error> {
        let mut matches = Vec::new();
        while let Some(raw) = entries.next_element::<&RawValue>()? {
            let Identity { name } = serde_json::from_str(raw.get()).map_err(A::Error::custom)?;
            if name == self.0 {
                matches.push(serde_json::from_str(raw.get()).map_err(A::Error::custom)?);
            }
        }
        Ok(matches)
    }
}

#[cfg(test)]
mod tests {
    use super::declarations;
    use serde_json::json;

    #[test]
    fn schema_filter_materializes_only_selected_declarations() {
        // Valid JSON outside Value's number range can live in custom metadata.
        let body = r#"[{"name":"other","type":"number","metadata":1e500},
            {"name":"po\u0073t","type":"document","custom":[1,2]},
            {"name":"post","type":"object"}]"#;
        assert_eq!(
            declarations(body, Some("post")).unwrap(),
            vec![
                json!({"name":"post","type":"document","custom":[1,2]}),
                json!({"name":"post","type":"object"})
            ]
        );
        assert_eq!(
            declarations(body, Some("absent")).unwrap(),
            Vec::<serde_json::Value>::new()
        );
        assert!(declarations(body, Some("other")).is_err());
        assert!(declarations(body, None).is_err());
        assert!(declarations("[] trailing", Some("absent")).is_err());
    }
}
