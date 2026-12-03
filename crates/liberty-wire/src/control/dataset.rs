//! Dataset list, create and edit shapes (`GET /projects/{id}/datasets`,
//! `GET /datasets`, `PUT|PATCH /datasets/{name}`).

use liberty_core::{AclMode, DatasetName, Timestamp};
use serde::{Deserialize, Serialize};

use super::embeddings::EmbeddingsSettingsBody;

/// The `datasetProfile` of a content dataset.
pub const CONTENT_PROFILE: &str = "content";

/// The `datasetProfile` of a comments/tasks add-on dataset.
pub const COMMENTS_PROFILE: &str = "comments";

/// The `datasetProfile` reported for a dataset in listings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, strum::IntoStaticStr)]
#[serde(rename_all = "lowercase")]
#[strum(serialize_all = "lowercase")]
pub enum DatasetProfile {
    /// A content dataset (`"content"`).
    Content,
    /// A comments/tasks add-on dataset (`"comments"`).
    Comments,
}

impl DatasetProfile {
    /// The wire profile text (`"content"` or `"comments"`).
    pub fn as_str(self) -> &'static str {
        self.into()
    }
}

/// One dataset of a listing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DatasetInfo {
    /// The dataset name.
    pub name: DatasetName,
    /// Who may read it without a grant.
    pub acl_mode: AclMode,
    /// RFC 3339.
    pub created_at: Timestamp,
    /// The user who created it.
    pub created_by_user_id: String,
    /// `null` in every listing: the hosted API does not name the parent
    /// even for an add-on (fixture `comments-setup`).
    pub addon_for: Option<DatasetName>,
    /// [`DatasetProfile::Content`] for content datasets, or
    /// [`DatasetProfile::Comments`] for comments/tasks add-on datasets.
    pub dataset_profile: DatasetProfile,
    /// Dataset features; none yet.
    pub features: Vec<String>,
    /// Dataset tags; none yet.
    pub tags: Vec<DatasetTag>,
}

/// One entry of `tags[]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DatasetTag {
    /// The tag name.
    pub name: String,
    /// The tag title.
    pub title: String,
}

/// The query of a dataset listing: Studio asks for add-on datasets with
/// `?datasetProfile=comments&addonFor=<ds>`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DatasetListQuery {
    /// Only datasets of this profile.
    #[serde(default)]
    pub dataset_profile: Option<String>,
    /// Only add-on datasets of this dataset.
    #[serde(default)]
    pub addon_for: Option<String>,
    /// The request tag; ignored.
    #[serde(default)]
    pub tag: Option<String>,
}

/// The body of `PUT /datasets/{name}` (`DatasetCreateOptions`); the
/// client may send none at all.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateDatasetRequest {
    /// `public` (the default) or `private`. Text, not [`AclMode`]: the API
    /// answers any other value with a 400 that names the allowed ones
    /// (`custom` included, which needs per-role grants), not with the JSON
    /// body error a serde enum would give.
    #[serde(default)]
    pub acl_mode: Option<String>,
    /// Free text.
    #[serde(default)]
    pub description: Option<String>,
    /// The embeddings index to set up with the dataset.
    #[serde(default)]
    pub embeddings: Option<EmbeddingsSettingsBody>,
}

/// The body of `PATCH /datasets/{name}` (`client.datasets.edit`,
/// `DatasetEditOptions`): each field changes only when present; a `null`
/// description removes it. The client may send none at all.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EditDatasetRequest {
    /// `public` or `private`; text, as in [`CreateDatasetRequest`].
    #[serde(default)]
    pub acl_mode: Option<String>,
    /// Free text: absent keeps it, `null` removes it.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "::serde_with::rust::double_option"
    )]
    pub description: Option<Option<String>>,
}

/// The answer to `PUT /datasets/{name}` and `PATCH /datasets/{name}`
/// (`DatasetResponse`; oracle fixture
/// `dataset-create-delete`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateDatasetResponse {
    /// The dataset name.
    pub dataset_name: DatasetName,
    /// Its ACL mode.
    pub acl_mode: AclMode,
    /// Free text, or `null` when absent.
    pub description: Option<String>,
}

/// The answer to `DELETE /datasets/{name}` (oracle fixture
/// `dataset-create-delete`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeleteDatasetResponse {
    /// Always `true` (also when the dataset was already absent).
    pub deleted: bool,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn dataset_info_round_trips() {
        let value = json!({"name": "e2e", "aclMode": "public",
            "createdAt": "2026-01-01T00:00:00Z", "createdByUserId": "u1",
            "addonFor": null, "datasetProfile": "content", "features": [], "tags": []});
        let info: DatasetInfo = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(serde_json::to_value(&info).unwrap(), value);
    }

    #[test]
    fn create_request_takes_acl_mode_description_and_embeddings_only() {
        let request: CreateDatasetRequest =
            serde_json::from_value(json!({"aclMode": "private"})).unwrap();
        assert_eq!(request.acl_mode.as_deref(), Some("private"));
        let request: CreateDatasetRequest =
            serde_json::from_value(json!({"description": null, "embeddings": {"enabled": true}}))
                .unwrap();
        assert_eq!(request.embeddings.map(|e| e.enabled), Some(true));
        assert!(serde_json::from_value::<CreateDatasetRequest>(json!({"x": 1})).is_err());
        let removed: EditDatasetRequest =
            serde_json::from_value(json!({"description": null})).unwrap();
        assert_eq!(removed.description, Some(None));
        let kept: EditDatasetRequest =
            serde_json::from_value(json!({"aclMode": "public"})).unwrap();
        assert_eq!(
            (kept.acl_mode.as_deref(), kept.description),
            (Some("public"), None)
        );
        assert_eq!(
            serde_json::to_value(CreateDatasetResponse {
                dataset_name: "e2e".parse().unwrap(),
                acl_mode: AclMode::Public,
                description: None,
            })
            .unwrap(),
            json!({"datasetName": "e2e", "aclMode": "public", "description": null})
        );
        assert_eq!(
            serde_json::to_value(DeleteDatasetResponse { deleted: true }).unwrap(),
            json!({"deleted": true})
        );
    }
}
