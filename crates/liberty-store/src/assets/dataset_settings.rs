//! Per-dataset asset settings: the private-asset mode
//! (`datasets.asset_access`, opt-in per dataset, M4 Q5).

use std::fmt;
use std::str::FromStr;

use liberty_core::DatasetScope;

use crate::catalog::{Catalog, decode, resolve_live_row};
use crate::error::StoreError;

/// Who may fetch a dataset's assets from the CDN routes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AssetAccess {
    /// Anyone who knows the URL (Sanity's default).
    Public,
    /// Only callers authenticated for the project. The serving layer
    /// requires a bearer token and does not apply document grants.
    Private,
}

impl AssetAccess {
    /// The database spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Public => "public",
            Self::Private => "private",
        }
    }
}

impl fmt::Display for AssetAccess {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// An asset access mode other than `public` or `private`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("unknown asset access mode {0:?}")]
pub struct AssetAccessError(pub String);

impl FromStr for AssetAccess {
    type Err = AssetAccessError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        match text {
            "public" => Ok(Self::Public),
            "private" => Ok(Self::Private),
            other => Err(AssetAccessError(other.to_owned())),
        }
    }
}

impl Catalog {
    /// The asset access mode of the dataset `scope` names (current, never
    /// cached: it is security state). [`StoreError::ProjectNotFound`] or
    /// [`StoreError::DatasetNotFound`] when they do not exist. One
    /// statement.
    pub async fn asset_access(&self, scope: &DatasetScope) -> Result<AssetAccess, StoreError> {
        let row = resolve_live_row(&self.pool, scope).await?;
        decode("datasets.asset_access", row.asset_access)
    }

    /// Sets the asset access mode of the dataset `scope` names;
    /// [`StoreError::DatasetNotFound`] when it does not exist (a missing
    /// project reads as a missing dataset). One statement.
    pub async fn set_asset_access(
        &self,
        scope: &DatasetScope,
        access: AssetAccess,
    ) -> Result<(), StoreError> {
        let updated = sqlx::query!(
            "UPDATE live_datasets SET asset_access = $3 WHERE project_id = $1 AND name = $2",
            scope.project.as_str(),
            scope.dataset.as_str(),
            access.as_str(),
        )
        .execute(&self.pool)
        .await?
        .rows_affected();
        if updated == 0 {
            return Err(StoreError::DatasetNotFound(scope.clone()));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::AssetAccess;

    #[test]
    fn asset_access_round_trips_its_spelling() {
        for mode in [AssetAccess::Public, AssetAccess::Private] {
            assert_eq!(mode.to_string().parse::<AssetAccess>(), Ok(mode));
        }
        assert!("custom".parse::<AssetAccess>().is_err());
    }
}
