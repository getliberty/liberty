//! Live role-based [`ScheduledPublishAuthorizer`] backed by `public.users`,
//! `public.memberships`, `public.roles`, and [`CompiledGrants`] (M5 Task G2b,
//! plan Q9; human review: auth).
//!
//! At scheduled publish time, re-resolves `scheduled_by`'s current account
//! standing and project membership role from Postgres, compiles the role's
//! current [`WriteGrants`], and returns them in
//! [`PublishAuthorization::Allowed`] so `Store::commit` enforces per-document
//! grants atomically on the exact release snapshot. If the user was removed,
//! disabled, lost membership, or has no write permissions, returns
//! [`PublishAuthorization::Denied`] so the scheduler fails terminally and
//! records `error.message` on `_.releases.<id>`.

use std::future::Future;
use std::pin::Pin;

use liberty_core::{ReleaseId, UserId};
use liberty_store::{
    DatasetHandle, PublishAuthorization, ScheduledPublishAuthorizer, Store, StoreError,
};

use crate::access::write_grants;
use crate::identity::Identity;

/// Production [`ScheduledPublishAuthorizer`] enforcing live user status,
/// project membership, and compiled role [`WriteGrants`] at publish time
/// (M5 plan Q9).
#[derive(Debug, Clone)]
pub struct RoleScheduledPublishAuthorizer {
    store: Store,
}

impl RoleScheduledPublishAuthorizer {
    /// Creates an authorizer backed by `store`.
    pub fn new(store: Store) -> Self {
        Self { store }
    }

    async fn check(
        &self,
        dataset: &DatasetHandle,
        scheduled_by: &str,
    ) -> Result<PublishAuthorization, StoreError> {
        let Ok(user_id) = scheduled_by.parse::<UserId>() else {
            return Ok(denied(format!(
                "scheduled_by \"{scheduled_by}\" is not a valid user id"
            )));
        };
        let Some(stored_user) = self.store.access().users().find_by_id(&user_id).await? else {
            return Ok(denied(format!("user \"{scheduled_by}\" no longer exists")));
        };
        if stored_user.disabled_at.is_some() {
            return Ok(denied(format!("user \"{scheduled_by}\" is disabled")));
        }
        let Some(membership) = self
            .store
            .access()
            .memberships()
            .find(&dataset.scope.project, &user_id)
            .await?
        else {
            return Ok(denied(format!(
                "user \"{scheduled_by}\" is no longer a member of project \"{}\"",
                dataset.scope.project
            )));
        };
        let identity = Identity::for_user(
            &stored_user.id,
            stored_user.name,
            stored_user.email,
            Some(&membership.role_name),
        )?;
        let addon = identity.grant_profile(&self.store, dataset).await?;
        let loaded = identity
            .load_roles(&self.store, &dataset.scope.project)
            .await?;
        let invalid = |error: super::GrantError| StoreError::InvalidStoredValue {
            column: "roles.grants",
            value: membership.role_name.clone(),
            reason: error.to_string(),
        };
        let Some(compiled) = loaded.compile(addon).map_err(invalid)? else {
            return Ok(denied(format!(
                "role \"{}\" no longer exists in project \"{}\"",
                membership.role_name, dataset.scope.project
            )));
        };
        let grants = write_grants(&identity, &dataset.scope, Some(&compiled)).map_err(invalid)?;
        if grants.is_deny_all() {
            return Ok(denied(format!(
                "user \"{scheduled_by}\" with role \"{}\" lacks permission to publish",
                membership.role_name
            )));
        }
        Ok(PublishAuthorization::Allowed(grants))
    }
}

impl ScheduledPublishAuthorizer for RoleScheduledPublishAuthorizer {
    fn authorize<'a>(
        &'a self,
        dataset: &'a DatasetHandle,
        _release: &'a ReleaseId,
        scheduled_by: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<PublishAuthorization, StoreError>> + Send + 'a>> {
        Box::pin(async move { self.check(dataset, scheduled_by).await })
    }
}

fn denied(reason: String) -> PublishAuthorization {
    PublishAuthorization::Denied { reason }
}
