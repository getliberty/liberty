//! The catalog: projects, datasets, addon datasets, per-user key-value
//! settings, per-user, per-project preferences and project tokens.

mod access_generation;
mod addon;
mod cors;
mod datasets;
mod entries;
mod graphql_apis;
mod keyvalue;
mod model;
mod preferences;
mod projects;
mod tokens;

pub use access_generation::AccessGeneration;
pub use addon::{AddonProfile, AddonProfileError, Addons, DatasetListing};
pub use datasets::{
    DatasetOrigin, EmbeddingsInput, ManifestDeployment, ProjectionTooLong,
    StoredEmbeddingsSettings, StoredEmbeddingsStatus, StoredEmbeddingsStatusError,
    WorkspaceManifest,
};
pub(crate) use datasets::{resolve_live_row, resolve_on};
pub use entries::{RepeatedSettingKey, SettingEntries};
pub use keyvalue::{KeyValue, KeyValueEntry};
pub(crate) use model::decode;
pub use model::{Catalog, DEFAULT_ORGANIZATION, DatasetHandle, DatasetRow, NewProject, ProjectRow};
pub use preferences::{PreferenceOwner, Preferences, StoredPreferences};
pub(crate) use projects::StoredProject;
pub use tokens::{StoredToken, Tokens};
