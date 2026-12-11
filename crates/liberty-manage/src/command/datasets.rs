//! Datasets (`dataset.*`; task MN3, purge MD4): inputs/outputs here, each
//! operation in its own submodule. Human review: tenant scope and deletes.

mod create;
mod delete;
mod edit;
mod fork;
mod list;
mod mirror;

pub use fork::{Fork, Forked};
pub use mirror::{MirrorInfo, MirrorPromote, MirrorPromoted, MirrorStateKind, MirrorStatus};

use futures_util::future::BoxFuture;
use liberty_core::{AclMode, DatasetName, DatasetScope, ProjectId};
use liberty_store::{DatasetRow, EmbeddingsInput, ManageCatalog};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::fields::present;
use crate::audit::Fields;
use crate::catalog::TargetLevel;
use crate::error::{Error, Missing, ValidationError};
use crate::service::{Call, ManageTx, RowIdentity, target_gone};

const NO_DATASET: Error = Error::NotFound(Missing::Target(TargetLevel::Dataset));

/// `dataset.list`: the datasets of a project.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct List {
    /// Resume after the last dataset name returned. Repeat until the page is empty.
    pub after: Option<DatasetName>,
    /// Maximum results per page. Defaults to the largest supported page.
    pub limit: Option<std::num::NonZeroU8>,

    /// The project.
    pub project: ProjectId,
}

/// Who may read a dataset without a grant: Sanity's `aclMode`. `custom`
/// (per-role grants) is not offered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Visibility {
    /// Anyone reads its published documents.
    #[default]
    Public,
    /// Only callers with a read grant read it.
    Private,
}

impl Visibility {
    /// The store's ACL mode for this visibility.
    pub const fn acl_mode(self) -> AclMode {
        match self {
            Self::Public => AclMode::Public,
            Self::Private => AclMode::Private,
        }
    }
}

/// `dataset.create`: a new, empty dataset. Its name must be free among the
/// project's live datasets (a deleted dataset's name is free at once).
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Create {
    /// The project.
    pub project: ProjectId,
    /// The dataset.
    pub dataset: DatasetName,
    /// Who may read it. Defaults to `public`, as Sanity's.
    #[serde(default)]
    pub acl_mode: Visibility,
    /// A note on what the dataset holds. Never audited.
    #[serde(default)]
    pub description: Option<String>,
    /// Its semantic search index. Defaults to none.
    #[serde(default)]
    pub embeddings: Embeddings,
}

/// A new dataset's semantic search index: Sanity's `embeddings` settings.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Embeddings {
    /// Whether to index the dataset's documents.
    pub enabled: bool,
    /// A GROQ projection of what to index; kept only while enabled.
    #[serde(default)]
    pub projection: Option<String>,
}

impl Embeddings {
    /// The store's settings; a projection over the byte bound is refused.
    fn input(&self) -> Result<EmbeddingsInput<'_>, ValidationError> {
        EmbeddingsInput::new(self.enabled, self.projection.as_deref()).map_err(|error| {
            ValidationError::Field {
                field: "embeddings.projection",
                reason: error.to_string(),
            }
        })
    }
}

/// `dataset.edit`: change a dataset's visibility, its description, or both.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Edit {
    /// The project.
    pub project: ProjectId,
    /// The dataset.
    pub dataset: DatasetName,
    /// Who may read it from now on; unchanged when absent.
    #[serde(default)]
    pub acl_mode: Option<Visibility>,
    /// Its new description; unchanged when absent, removed by `null`.
    /// Never audited.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "Option<String>")]
    pub description: Option<Option<String>>,
}

/// `dataset.delete`: tombstone a dataset; its purge runs later.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Delete {
    /// The project.
    pub project: ProjectId,
    /// The dataset.
    pub dataset: DatasetName,
}

/// What `dataset.delete` did. Without a confirmation (Sanity's HTTP
/// route), deleting a missing dataset of an admitted project is not an
/// error, as Sanity's: the dataset is gone either way.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum Removal {
    /// The dataset was live and is now a tombstone.
    Deleted,
    /// No live dataset had the name; nothing changed.
    AlreadyAbsent,
}

/// `alias.list`: the dataset aliases of a project. Liberty has none, so
/// the answer is always empty; `sanity datasets list` reads it.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AliasList {
    /// The project.
    pub project: ProjectId,
}

/// A dataset's discovery fields. Descriptions and creator ids stay private.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Summary {
    /// Dataset name within the selected project.
    pub name: DatasetName,
    /// Current access mode.
    #[serde(serialize_with = "serialize_display")]
    #[schemars(with = "String")]
    pub acl_mode: AclMode,
}

impl From<DatasetRow> for Summary {
    fn from(row: DatasetRow) -> Self {
        Self {
            name: row.name,
            acl_mode: row.acl_mode,
        }
    }
}

/// One dataset of `dataset.list`: its discovery fields and, for a caller
/// who may change it (`ProjectDatasets` update, as `dataset.edit`'s
/// answer), its description.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Listed {
    /// Its name and access mode.
    #[serde(flatten)]
    pub summary: Summary,
    /// Absent unless the caller may change the dataset; then its
    /// description, `null` when it has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<Option<String>>")]
    pub description: Option<Option<String>>,
    /// Active mirror replica metadata when this dataset is mirrored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mirror: Option<MirrorInfo>,
}

/// What `dataset.edit` answers: the dataset as it now is, its description
/// included (Sanity's `DatasetResponse`). Only a caller who may change the
/// dataset sees it; discovery ([`Summary`]) never does.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Edited {
    /// Its name and access mode.
    #[serde(flatten)]
    pub summary: Summary,
    /// Its description, if any.
    pub description: Option<String>,
}

impl From<DatasetRow> for Edited {
    fn from(row: DatasetRow) -> Self {
        Self {
            description: row.description.clone(),
            summary: row.into(),
        }
    }
}

/// The scope of `dataset` in `project`.
fn scope_of(project: &ProjectId, dataset: &DatasetName) -> DatasetScope {
    DatasetScope {
        project: project.clone(),
        dataset: dataset.clone(),
    }
}

/// The audit fields of a dataset: its name.
fn named(dataset: &DatasetName) -> Fields {
    Fields::new().with("dataset", dataset)
}

/// Locks the dataset row and returns its creation instant for destructive
/// confirmation binding (used by `dataset.delete`; `dataset.mirror.promote`
/// binds to `mirror_state.created_at` via `mirror_identity`).
fn dataset_identity<'a>(
    project: &'a ProjectId,
    dataset: &'a DatasetName,
    call: &'a Call<'a>,
    tx: &'a mut ManageTx,
) -> BoxFuture<'a, crate::error::Result<RowIdentity>> {
    Box::pin(async move {
        let scope = scope_of(project, dataset);
        ManageCatalog::lock_dataset(tx.conn(), call.scope(), &scope)
            .await
            .map_err(target_gone)?
            .map(RowIdentity::created_at)
            .ok_or(NO_DATASET)
    })
}

/// Wires a destructive dataset command (`dataset.delete`, `dataset.mirror.promote`)
/// to `Handler`, sharing `Subject::Dataset` and binding confirmation identity via `$identity`.
macro_rules! impl_dataset_destructive_handler {
    ($cmd:ty, $output:ty, $plan:expr, $identity:path, $apply:path) => {
        impl crate::service::Handler for $cmd {
            fn subject(&self) -> crate::audit::Subject {
                crate::audit::Subject::Dataset(self.dataset.clone())
            }

            fn plan(&self) -> crate::error::Result<crate::audit::Change> {
                ($plan)(self)
            }

            fn identity<'a>(
                &'a self,
                call: &'a crate::service::Call<'a>,
                tx: &'a mut crate::service::ManageTx,
            ) -> futures_util::future::BoxFuture<
                'a,
                crate::error::Result<crate::service::RowIdentity>,
            > {
                $identity(&self.project, &self.dataset, call, tx)
            }

            fn apply<'a>(
                self,
                call: &'a crate::service::Call<'a>,
                tx: &'a mut crate::service::ManageTx,
            ) -> futures_util::future::BoxFuture<
                'a,
                crate::error::Result<crate::service::Applied<$output>>,
            > {
                Box::pin($apply(self, call, tx))
            }
        }
    };
}
pub(super) use impl_dataset_destructive_handler;

fn serialize_display<S: serde::Serializer>(
    value: &impl std::fmt::Display,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.collect_str(value)
}
