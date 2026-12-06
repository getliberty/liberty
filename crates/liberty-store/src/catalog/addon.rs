//! Addon datasets (`public.dataset_addons`, migration `0011_dataset_addons.sql`;
//! M5 Task C1). Reads `live_datasets` (migration `0023`); always `private`.

use std::fmt;
use std::str::FromStr;

use liberty_core::{DatasetName, DatasetNameError, DatasetScope, ProjectId};
use sqlx::{Acquire as _, Postgres, Transaction};
use time::OffsetDateTime;

mod ensure;

use super::{Catalog, DatasetHandle, DatasetRow, decode};
use crate::error::StoreError;
use crate::manage::{Refusal, joined, settle};

/// Supported addon dataset profiles (`dataset_addons.profile`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AddonProfile {
    /// Comments and tasks addon dataset (`<dataset>-comments`).
    Comments,
}

impl AddonProfile {
    /// Wire and database spelling of this profile.
    pub const fn as_str(self) -> &'static str {
        let Self::Comments = self;
        "comments"
    }

    /// Suffix appended to the parent dataset name when creating an addon.
    pub const fn suffix(self) -> &'static str {
        let Self::Comments = self;
        "-comments"
    }

    /// Derives the addon dataset name for `parent` (e.g. `<parent>-comments`).
    pub fn dataset_name(self, parent: &DatasetName) -> Result<DatasetName, DatasetNameError> {
        format!("{}{}", parent.as_str(), self.suffix()).parse()
    }
}

impl fmt::Display for AddonProfile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// An addon profile other than the supported values in [`AddonProfile`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("unknown addon profile {0:?}")]
pub struct AddonProfileError(pub String);

impl FromStr for AddonProfile {
    type Err = AddonProfileError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        match text {
            "comments" => Ok(Self::Comments),
            other => Err(AddonProfileError(other.to_owned())),
        }
    }
}

/// A live dataset together with its addon metadata when it is an addon dataset.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DatasetListing {
    /// The dataset row.
    pub dataset: DatasetRow,
    /// The addon profile (`None` for content datasets).
    pub profile: Option<AddonProfile>,
    /// The parent dataset name (`None` for content datasets).
    pub addon_for: Option<DatasetName>,
}

/// Addon dataset operations on [`Catalog::addons`].
#[derive(Debug, Clone, Copy)]
pub struct Addons<'c> {
    catalog: &'c Catalog,
}

impl Catalog {
    /// Addon dataset operations (`public.dataset_addons`).
    pub fn addons(&self) -> Addons<'_> {
        Addons { catalog: self }
    }
}

impl Addons<'_> {
    /// Atomically creates a private addon dataset for `parent` with `profile`.
    pub async fn setup(
        &self,
        parent: &DatasetHandle,
        profile: AddonProfile,
        created_by: &str,
    ) -> Result<DatasetRow, StoreError> {
        let dataset = profile
            .dataset_name(&parent.scope.dataset)
            .map_err(|reason| StoreError::InvalidAddonDatasetName {
                parent: parent.scope.clone(),
                reason,
            })?;
        let addon_scope = DatasetScope {
            project: parent.scope.project.clone(),
            dataset,
        };
        let mut conn = self.catalog.pool.acquire().await?;
        let mut tx = conn.begin().await?;
        let row = setup_in_tx(&mut tx, parent, &addon_scope, profile, created_by).await?;
        tx.commit().await?;
        Ok(row)
    }

    /// Returns the [`AddonProfile`] of `dataset_id`, or `None` for a content dataset.
    pub async fn profile_by_id(&self, dataset_id: i32) -> Result<Option<AddonProfile>, StoreError> {
        let raw = sqlx::query_scalar!(
            "SELECT profile FROM dataset_addons WHERE dataset_id = $1",
            dataset_id
        )
        .fetch_optional(&self.catalog.pool)
        .await?;
        raw.map(|p| decode("dataset_addons.profile", p)).transpose()
    }

    /// Lists every live dataset in `project` ordered by name, with addon
    /// metadata attached. Returns [`StoreError::ProjectNotFound`] when missing.
    pub async fn list_datasets(
        &self,
        project: &ProjectId,
    ) -> Result<Vec<DatasetListing>, StoreError> {
        let rows = sqlx::query_as!(
            ListedRow,
            r#"SELECT d.name AS "name?",
                      d.acl_mode AS "acl_mode?",
                      d.description,
                      d.created_by AS "created_by?",
                      d.created_at AS "created_at?",
                      da.profile AS "profile?",
                      parent.name AS "addon_for?"
               FROM projects p
               LEFT JOIN live_datasets d ON d.project_id = p.project_id
               LEFT JOIN dataset_addons da ON da.dataset_id = d.dataset_id
               LEFT JOIN live_datasets parent ON parent.dataset_id = da.addon_for
               WHERE p.project_id = $1
               ORDER BY d.name"#,
            project.as_str(),
        )
        .fetch_all(&self.catalog.pool)
        .await?;
        if rows.is_empty() {
            return Err(StoreError::ProjectNotFound);
        }
        rows.into_iter()
            .filter(|row| row.name.is_some())
            .map(DatasetListing::try_from)
            .collect()
    }
}

async fn setup_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    parent: &DatasetHandle,
    addon_scope: &DatasetScope,
    profile: AddonProfile,
    created_by: &str,
) -> Result<DatasetRow, StoreError> {
    let live_parent = sqlx::query_scalar!(
        "SELECT dataset_id FROM live_datasets
         WHERE dataset_id = $1 AND project_id = $2
           AND NOT EXISTS (SELECT 1 FROM dataset_addons WHERE dataset_id = $1)
         FOR SHARE",
        parent.id,
        parent.scope.project.as_str(),
    )
    .fetch_optional(&mut **tx)
    .await?;
    if live_parent.is_none() {
        return Err(StoreError::DatasetNotFound(parent.scope.clone()));
    }
    let (addon_id, row) =
        insert_addon_dataset(tx, parent, addon_scope, profile, created_by).await?;
    let mut sp = tx.begin().await?;
    let linked = sqlx::query!(
        "INSERT INTO dataset_addons (dataset_id, profile, addon_for) VALUES ($1, $2, $3)",
        addon_id,
        profile.as_str(),
        parent.id,
    )
    .execute(&mut *sp)
    .await;
    match settle(sp, linked).await? {
        Ok(_) => Ok(row),
        Err(Refusal::Taken(_)) => Err(StoreError::AddonLimitExceeded {
            parent: parent.scope.clone(),
            profile,
        }),
        Err(Refusal::ParentGone) => Err(StoreError::DatasetNotFound(parent.scope.clone())),
    }
}

async fn insert_addon_dataset(
    tx: &mut Transaction<'_, Postgres>,
    parent: &DatasetHandle,
    addon_scope: &DatasetScope,
    profile: AddonProfile,
    created_by: &str,
) -> Result<(i32, DatasetRow), StoreError> {
    let mut sp = tx.begin().await?;
    let inserted = sqlx::query!(
        "INSERT INTO datasets (project_id, name, acl_mode, description, created_by)
         VALUES ($1, $2, 'private', NULL, $3)
         RETURNING dataset_id, name, acl_mode, description, created_by, created_at",
        addon_scope.project.as_str(),
        addon_scope.dataset.as_str(),
        created_by,
    )
    .fetch_one(&mut *sp)
    .await;
    match settle(sp, inserted).await? {
        Ok(r) => Ok((
            r.dataset_id,
            DatasetRow {
                name: decode("datasets.name", r.name)?,
                acl_mode: decode("datasets.acl_mode", r.acl_mode)?,
                description: r.description,
                created_by: r.created_by,
                created_at: r.created_at,
            },
        )),
        Err(Refusal::Taken(_)) => {
            let exists = sqlx::query_scalar!(
                r#"SELECT EXISTS (
                     SELECT 1 FROM dataset_addons da
                     JOIN live_datasets ld ON ld.dataset_id = da.dataset_id
                     WHERE da.addon_for = $1 AND da.profile = $2
                   ) AS "exists!""#,
                parent.id,
                profile.as_str(),
            )
            .fetch_one(&mut **tx)
            .await?;
            Err(if exists {
                StoreError::AddonLimitExceeded {
                    parent: parent.scope.clone(),
                    profile,
                }
            } else {
                StoreError::DatasetExists(addon_scope.clone())
            })
        }
        Err(Refusal::ParentGone) => Err(StoreError::ProjectNotFound),
    }
}

struct ListedRow {
    name: Option<String>,
    acl_mode: Option<String>,
    description: Option<String>,
    created_by: Option<String>,
    created_at: Option<OffsetDateTime>,
    profile: Option<String>,
    addon_for: Option<String>,
}

impl TryFrom<ListedRow> for DatasetListing {
    type Error = StoreError;

    fn try_from(row: ListedRow) -> Result<Self, StoreError> {
        let dataset = DatasetRow {
            name: decode("datasets.name", joined("datasets.name", row.name)?)?,
            acl_mode: decode(
                "datasets.acl_mode",
                joined("datasets.acl_mode", row.acl_mode)?,
            )?,
            description: row.description,
            created_by: joined("datasets.created_by", row.created_by)?,
            created_at: joined("datasets.created_at", row.created_at)?,
        };
        let (profile, addon_for) = row
            .profile
            .map(|raw| -> Result<_, StoreError> {
                let parent = joined("dataset_addons.addon_for", row.addon_for)?;
                Ok((
                    decode("dataset_addons.profile", raw)?,
                    decode("datasets.name", parent)?,
                ))
            })
            .transpose()?
            .unzip();
        Ok(Self {
            dataset,
            profile,
            addon_for,
        })
    }
}

#[cfg(test)]
mod tests {
    use liberty_core::{DatasetName, DatasetNameError};

    use super::{AddonProfile, AddonProfileError};

    #[test]
    fn addon_profile_round_trips_and_derives_names() {
        assert_eq!(AddonProfile::Comments.as_str(), "comments");
        assert_eq!(AddonProfile::Comments.suffix(), "-comments");
        assert_eq!(AddonProfile::Comments.to_string(), "comments");
        assert_eq!(
            "comments".parse::<AddonProfile>(),
            Ok(AddonProfile::Comments)
        );
        assert_eq!(
            "other".parse::<AddonProfile>(),
            Err(AddonProfileError("other".to_owned()))
        );

        let parent: DatasetName = "production".parse().unwrap();
        assert_eq!(
            AddonProfile::Comments
                .dataset_name(&parent)
                .unwrap()
                .as_str(),
            "production-comments"
        );
        let too_long: DatasetName = "a".repeat(60).parse().unwrap();
        assert_eq!(
            AddonProfile::Comments.dataset_name(&too_long),
            Err(DatasetNameError::TooLong)
        );
    }
}
