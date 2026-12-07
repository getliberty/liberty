//! Organizations in the scope: listing, lookup, creation, updates and
//! deletion for members and administrators, and the id-and-name lookup a
//! project member gets of its organization.
//! - `members`: an organization's human members and their roles.
//! - `tenant_lock`: the lock every management change of an organization or
//!   a project takes first.
//! - `writes`: organization creation, updates and deletion.

mod members;
mod tenant_lock;
mod writes;

pub use tenant_lock::ChangedTenant;
pub use writes::{OrganizationChange, OrganizationDeleteBlocker, OrganizationDraft};

use liberty_core::OrganizationId;
use sqlx::PgConnection;
use time::OffsetDateTime;

use super::scope::{ManageCatalog, TenantScope, page_ids};
use crate::catalog::decode;
use crate::error::StoreError;
use crate::pool::MapQueryExt as _;

/// A stored organization.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrganizationRow {
    /// Its id.
    pub id: OrganizationId,
    /// Its display name.
    pub name: String,
    /// Its URL slug, if it has one.
    pub slug: Option<String>,
    /// When it was created.
    pub created_at: OffsetDateTime,
    /// When it was last updated.
    pub updated_at: OffsetDateTime,
}

impl ManageCatalog {
    /// The organizations `scope` holds as a member or more, by id.
    pub async fn organizations(
        conn: &mut PgConnection,
        scope: &TenantScope,
    ) -> Result<Vec<OrganizationRow>, StoreError> {
        Self::organizations_among(conn, &scope.member_organization_ids()).await
    }

    /// One grant-filtered page of directly visible organizations, by id.
    pub async fn organization_page(
        conn: &mut PgConnection,
        scope: &TenantScope,
        allows: impl Fn(&OrganizationId) -> bool,
        after: Option<&OrganizationId>,
        limit: std::num::NonZeroU8,
    ) -> Result<Vec<OrganizationRow>, StoreError> {
        let ids = page_ids(
            scope.organizations(),
            after.map(OrganizationId::as_str),
            limit,
            |o| o.id.as_str(),
            |o| o.is_target() && allows(&o.id),
        );
        Self::organizations_among(conn, &ids).await
    }

    async fn organizations_among(
        conn: &mut PgConnection,
        ids: &[&str],
    ) -> Result<Vec<OrganizationRow>, StoreError> {
        sqlx::query_as!(
            StoredOrganization,
            "SELECT o.organization_id, o.name, o.slug, o.created_at, o.updated_at FROM organizations o
             WHERE o.organization_id = ANY($1) ORDER BY o.organization_id",
            ids as &[&str],
        )
        .fetch_decoded_all(&mut *conn)
        .await
    }

    /// One organization `scope` holds as a member or more;
    /// [`StoreError::OrganizationNotFound`] when it is missing, outside the
    /// scope, or seen only through a project.
    pub async fn organization(
        conn: &mut PgConnection,
        scope: &TenantScope,
        id: &OrganizationId,
    ) -> Result<OrganizationRow, StoreError> {
        let organization = scope
            .organization(id)
            .filter(|o| o.is_target())
            .ok_or(StoreError::OrganizationNotFound)?;
        sqlx::query_as!(
            StoredOrganization,
            "SELECT o.organization_id, o.name, o.slug, o.created_at, o.updated_at FROM organizations o
             WHERE o.organization_id = ANY($1) AND o.organization_id = $2",
            &[organization.id.as_str()] as &[&str],
            id.as_str(),
        )
        .fetch_optional(&mut *conn)
        .await?
        .ok_or(StoreError::OrganizationNotFound)?
        .try_into()
    }

    /// The id and name of an organization the scope holds at any
    /// visibility (a project member's view of its organization);
    /// [`StoreError::OrganizationNotFound`] when it is missing or outside
    /// the scope.
    pub async fn organization_name(
        conn: &mut PgConnection,
        scope: &TenantScope,
        id: &OrganizationId,
    ) -> Result<OrganizationName, StoreError> {
        let row = sqlx::query!(
            "SELECT o.organization_id, o.name FROM organizations o
             WHERE o.organization_id = ANY($1) AND o.organization_id = $2",
            &scope.visible_organization_ids() as &[&str],
            id.as_str(),
        )
        .fetch_optional(&mut *conn)
        .await?
        .ok_or(StoreError::OrganizationNotFound)?;
        Ok(OrganizationName {
            id: decode("organizations.organization_id", row.organization_id)?,
            name: row.name,
        })
    }
}

/// An organization as a project member sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrganizationName {
    /// Its id.
    pub id: OrganizationId,
    /// Its display name.
    pub name: String,
}

/// An `organizations` row as read.
pub(super) struct StoredOrganization {
    pub(super) organization_id: String,
    pub(super) name: String,
    pub(super) slug: Option<String>,
    pub(super) created_at: OffsetDateTime,
    pub(super) updated_at: OffsetDateTime,
}

impl TryFrom<StoredOrganization> for OrganizationRow {
    type Error = StoreError;

    fn try_from(row: StoredOrganization) -> Result<Self, StoreError> {
        Ok(Self {
            id: decode("organizations.organization_id", row.organization_id)?,
            name: row.name,
            slug: row.slug,
            created_at: row.created_at,
            updated_at: row.updated_at,
        })
    }
}
