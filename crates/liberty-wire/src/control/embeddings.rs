//! Dataset embeddings settings (`GET|PUT /datasets/{name}/settings/embeddings`
//! on a project host, `/projects/{id}/datasets/{name}/settings/embeddings`
//! on the global host; `@sanity/client` `src/datasets/DatasetsClient.ts`,
//! types `EmbeddingsSettings`, `EmbeddingsSettingsBody`), and the
//! `embeddings` option of `PUT /datasets/{name}`.

use serde::{Deserialize, Serialize};

/// What a client asks for: the body of `PUT …/settings/embeddings` and the
/// `embeddings` key of a dataset creation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EmbeddingsSettingsBody {
    /// Whether the dataset should have an embeddings index.
    pub enabled: bool,
    /// The GROQ projection of each document that is embedded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projection: Option<String>,
}

/// A dataset's embeddings settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EmbeddingsSettings {
    /// Whether the dataset has an embeddings index.
    pub enabled: bool,
    /// The GROQ projection of each document that is embedded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projection: Option<String>,
    /// The index's state.
    pub status: EmbeddingsStatus,
}

/// The state of a dataset's embeddings index (oracle fixtures
/// `dataset-create-delete` and `embeddings-settings`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum EmbeddingsStatus {
    /// No index: `{"enabled": false, "status": "disabled"}`.
    Disabled,
    /// Enabled on dataset creation: `{"enabled": true, "status": "ready"}`.
    Ready,
    /// Enabled or updated via `PUT .../settings/embeddings`.
    Updating,
}

/// The empty `{}` body returned by `PUT .../settings/embeddings` (200 on
/// disable, 202 on enable; oracle fixture `embeddings-settings`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmbeddingsUpdateResponse {}

impl EmbeddingsSettings {
    /// A dataset without an embeddings index.
    pub const DISABLED: Self = Self {
        enabled: false,
        projection: None,
        status: EmbeddingsStatus::Disabled,
    };
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn disabled_matches_the_observed_body() {
        assert_eq!(
            serde_json::to_value(EmbeddingsSettings::DISABLED).unwrap(),
            json!({"enabled": false, "status": "disabled"})
        );
        assert_eq!(
            serde_json::to_value(EmbeddingsSettings {
                enabled: true,
                projection: None,
                status: EmbeddingsStatus::Ready,
            })
            .unwrap(),
            json!({"enabled": true, "status": "ready"})
        );
        assert_eq!(
            serde_json::to_value(EmbeddingsSettings {
                enabled: true,
                projection: Some("myProjection".into()),
                status: EmbeddingsStatus::Updating,
            })
            .unwrap(),
            json!({"enabled": true, "projection": "myProjection", "status": "updating"})
        );
        assert_eq!(
            serde_json::to_value(EmbeddingsUpdateResponse {}).unwrap(),
            json!({})
        );
    }

    fn parse(value: serde_json::Value) -> Result<EmbeddingsSettingsBody, serde_json::Error> {
        serde_json::from_value(value)
    }

    #[test]
    fn body_takes_enabled_and_projection() {
        let body = parse(json!({"enabled": true, "projection": "{title}"})).unwrap();
        assert!(body.enabled);
        assert_eq!(body.projection.as_deref(), Some("{title}"));
        assert_eq!(parse(json!({"enabled": false})).unwrap().projection, None);
    }

    #[test]
    fn body_requires_enabled() {
        assert!(parse(json!({"projection": "{title}"})).is_err());
    }

    #[test]
    fn body_enabled_must_be_a_boolean() {
        assert!(parse(json!({"enabled": 1})).is_err());
    }

    #[test]
    fn body_refuses_unknown_keys() {
        assert!(parse(json!({"enabled": true, "x": 1})).is_err());
    }
}
