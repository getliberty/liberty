//! Request scope extractors (host, path segments, dataset scope, perspective,
//! ids) and shared per-user settings validation rules.
//! - `dataset_scope`: combined `(project, dataset)` extractors into `DatasetScope`.
//! - `document_ids`: raw `{ids}` path segment decoding.
//! - `path_segment`: typed `{version}`, `{dataset}`, `{project}` and `{tag}` segments.
//! - `perspective`: version-gated `perspective` resolution.
//! - `project_host`: resolved host target and project host extractor.
//! - `settings`: key, value and count rules for user/project settings.

mod dataset_scope;
mod document_ids;
mod path_segment;
pub(crate) mod perspective;
mod project_host;
mod settings;

pub(crate) use dataset_scope::{HostDataset, PathDataset};
pub(crate) use document_ids::{RawIds, ids};
pub use path_segment::{ApiVersion, DatasetName};
pub(crate) use path_segment::{CheckedProject, GraphqlTag, ProjectPath, decode, param, raw_param};
pub(crate) use project_host::Host;
pub use project_host::ProjectHost;
pub(crate) use settings::{check_count, check_key, check_value, distinct_keys, validation};
