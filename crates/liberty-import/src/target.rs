//! New imports use `Catalog::ensure_dataset` to create a missing dataset
//! in an existing project (Q9, the CLI's `allowCreation`). Resumes only
//! look up a live dataset. The management plane creates projects with
//! the hosted project id when URL paths must match.
//!
//! Access mode (decision `2026-12-14-import-creates-private-datasets`): a
//! dataset the import creates is private unless `--acl-mode` names another
//! mode. An existing dataset keeps its mode, even if public. An explicit mode
//! that differs from it is refused before anything is written. The mode
//! is the dataset's, not the job's: a resume is checked against the
//! dataset like any other run, so it is not part of the job's options.

use std::fmt;

use liberty_core::{AclMode, DatasetScope, ProjectId};
use liberty_store::{DatasetHandle, DatasetOrigin, ImportJobId, Store, StoreError};

use crate::options::IMPORT_AUTHOR;
use crate::{Error, Result};

/// The access mode an import asks for (`liberty import --acl-mode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TargetAcl {
    /// No mode named: a created dataset is [`TargetAcl::CREATED_DEFAULT`];
    /// an existing one keeps its own.
    #[default]
    Unspecified,
    /// A mode named: a created dataset gets it; an existing dataset with
    /// another mode is refused ([`TargetError::AclDiffers`]).
    Explicit(AclMode),
}

impl From<Option<AclMode>> for TargetAcl {
    fn from(mode: Option<AclMode>) -> Self {
        mode.map_or(Self::Unspecified, Self::Explicit)
    }
}

impl TargetAcl {
    /// Check the live handle returned by lookup or creation, including when
    /// another writer created the dataset first. Seed and import share this gate.
    pub fn check(self, handle: &DatasetHandle) -> std::result::Result<(), TargetError> {
        if let Self::Explicit(requested) = self
            && handle.acl_mode != requested
        {
            return Err(TargetError::AclDiffers {
                dataset: handle.scope.clone(),
                existing: handle.acl_mode,
                requested,
            });
        }
        Ok(())
    }

    /// The mode of a dataset created with no mode named: private, so an
    /// import never publishes what it did not say to publish.
    pub const CREATED_DEFAULT: AclMode = AclMode::Private;

    /// The mode a dataset this import creates gets.
    pub const fn for_creation(self) -> AclMode {
        match self {
            Self::Unspecified => Self::CREATED_DEFAULT,
            Self::Explicit(mode) => mode,
        }
    }
}

/// Why the target dataset cannot be imported into.
#[derive(Debug, thiserror::Error)]
pub enum TargetError {
    /// The target project does not exist (`liberty import` creates only datasets).
    #[error(
        "project `{project}` does not exist: create it first (the management API, or \
         `liberty seed --project {project} --dataset <name> --acl-mode private`), then import"
    )]
    ProjectNotFound {
        /// The missing project.
        project: ProjectId,
    },
    /// The original project or dataset is missing on resume.
    #[error(
        "dataset {dataset} not found for job {job}. Check the original `--project` and `--dataset`."
    )]
    ResumeTargetMissing {
        /// The requested dataset.
        dataset: DatasetScope,
        /// The job the operator wanted to resume.
        job: ImportJobId,
    },
    /// The dataset exists with another access mode than the one named.
    #[error(
        "dataset {dataset} exists with access mode {existing}, not the {requested} that \
         `--acl-mode` names; an import never changes an existing dataset's access mode. \
         next: leave out `--acl-mode` to accept the current mode, or choose another `--dataset`"
    )]
    AclDiffers {
        /// The existing dataset.
        dataset: DatasetScope,
        /// Its access mode, kept.
        existing: AclMode,
        /// The mode `--acl-mode` named.
        requested: AclMode,
    },
}

/// The dataset an import writes into, and whether this run created it.
/// The CLI prints it before writing so an interrupted run still names the mode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetDataset {
    /// The dataset, with its access mode.
    pub handle: DatasetHandle,
    /// Whether this run created it.
    pub origin: DatasetOrigin,
}

impl fmt::Display for TargetDataset {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (scope, acl) = (&self.handle.scope, self.handle.acl_mode);
        match self.origin {
            DatasetOrigin::Created => write!(f, "created dataset {scope} (access mode {acl})"),
            DatasetOrigin::Existing => write!(
                f,
                "dataset {scope} exists (access mode {acl}, unchanged: an import never changes \
                 an existing dataset's access mode)"
            ),
        }
    }
}

/// The dataset `scope` names. Only a new import may create it. A resume
/// requires a live dataset and the store later checks the job belongs to it.
/// A missing project yields [`TargetError::ProjectNotFound`] on creation.
/// A missing project or dataset yields [`TargetError::ResumeTargetMissing`]
/// on resume. An explicit `acl` that differs from the live mode yields
/// [`TargetError::AclDiffers`], including when another writer won creation.
pub async fn prepare_dataset(
    store: &Store,
    scope: &DatasetScope,
    acl: TargetAcl,
    resume: Option<ImportJobId>,
) -> Result<TargetDataset> {
    let (handle, origin) = if let Some(job) = resume {
        let handle = store.dataset(scope).await.map_err(|error| match error {
            StoreError::DatasetNotFound(_) | StoreError::ProjectNotFound => {
                Error::Target(TargetError::ResumeTargetMissing {
                    dataset: scope.clone(),
                    job,
                })
            }
            other => other.into(),
        })?;
        (handle, DatasetOrigin::Existing)
    } else {
        store
            .catalog()
            .ensure_dataset(scope, acl.for_creation(), IMPORT_AUTHOR)
            .await
            .map_err(|error| match error {
                StoreError::ProjectNotFound => Error::Target(TargetError::ProjectNotFound {
                    project: scope.project.clone(),
                }),
                other => other.into(),
            })?
    };
    acl.check(&handle)?;
    Ok(TargetDataset { handle, origin })
}
