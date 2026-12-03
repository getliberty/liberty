//! CLI workspace schema manifests, independent of Studio descriptors.

use liberty_core::DocumentId;
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;

/// The pinned CLI issues one request per workspace, even in a multi-workspace Studio.
#[derive(Debug, Deserialize)]
pub struct Deploy {
    /// Exactly one deployment. Reject larger batches before writing anything.
    pub schemas: [Manifest; 1],
}

/// A manifest in the pinned workspace format.
#[derive(Debug, Deserialize)]
pub struct Manifest {
    /// Format date of the serialized types.
    pub version: String,
    /// Optional parallel deployment, independent of the default schema.
    pub tag: Option<String>,
    /// Original workspace identity.
    pub workspace: Workspace,
    /// JSON array of types. Fields unknown to the server survive readback.
    pub schema: Box<RawValue>,
}

/// The original workspace name and display title.
#[derive(Debug, Deserialize, Serialize)]
pub struct Workspace {
    /// Studio resolves an unnamed workspace to `default`.
    pub name: String,
    /// Display title, when supplied.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

/// A manifest returned by list and ID lookup.
#[derive(Debug, Serialize)]
pub struct Stored {
    /// Workspace and optional tag encoded as a document ID.
    #[serde(rename = "_id")]
    pub id: DocumentId,
    /// Schema documents have type `system.schema`.
    #[serde(rename = "_type")]
    pub kind: &'static str,
    /// First deployment time, in RFC 3339.
    #[serde(rename = "_createdAt")]
    pub created_at: String,
    /// Format date of the stored types.
    pub version: String,
    /// Deployment tag when present.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
    /// Original workspace identity.
    pub workspace: Workspace,
    /// The API returns the deployed JSON as a string.
    pub schema: String,
}

/// Whether deletion found the requested deployment.
#[derive(Debug, Serialize)]
pub struct Deleted {
    /// True only when a row was removed.
    pub deleted: bool,
}

#[cfg(test)]
mod tests {
    use super::Deploy;

    #[test]
    fn cli_manifest_preserves_extensions_and_declaration_order() {
        let types = r#"[{"type":"document", "name":"post","fields":[{"name":"title","type":"string"}],"options":{"custom":true}}]"#;
        let body = format!(
            r#"{{"schemas":[{{"schema":{types},"version":"2025-05-01","workspace":{{"name":"default"}}}}]}}"#
        );
        let Deploy {
            schemas: [manifest],
        } = serde_json::from_str(&body).unwrap();
        assert_eq!(manifest.schema.get(), types);
        assert!(manifest.tag.is_none());
        assert!(manifest.workspace.title.is_none());
    }
}
