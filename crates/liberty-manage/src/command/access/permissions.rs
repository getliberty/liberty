//! Self inspection. The presented credential is authority only to ask
//! about its own grants. Like a filtered list, this is an instance read:
//! a missing or invisible tenant contributes no grants. Human review: tenancy.

use std::collections::BTreeMap;
use std::future::ready;

use liberty_core::{OrganizationId, ProjectId};
use liberty_store::StoreError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::service::{Call, ManageTx, ReadCommand};
use crate::{Action, PermissionSet, Resource, ResourceLevel, ResourcePermission, Target};

/// A tenant to inspect. Neither instance nor dataset grants are exposed.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum Tenant {
    /// One project.
    Project(ProjectId),
    /// One organization.
    Organization(OrganizationId),
}

/// Which named permissions the caller holds at this tenant.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Check {
    /// The tenant named in the request.
    pub tenant: Tenant,
    /// Dotted Access API names, preserving even unrecognized names.
    pub permissions: Vec<String>,
}

impl ReadCommand for Check {
    fn read(
        self,
        call: &Call<'_>,
        _: &mut ManageTx,
    ) -> impl Future<Output = crate::Result<Self::Output>> + Send {
        let (target, level) = match self.tenant {
            Tenant::Project(id) => (Target::Project(id), ResourceLevel::Project),
            Tenant::Organization(id) => (Target::Organization(id), ResourceLevel::Organization),
        };
        let (_, place) = target.admission(call.scope());
        let held = place.map_or(PermissionSet::EMPTY, |place| call.held_at(&place));
        // One scope lookup, then one bit test per known name. Sorting
        // deduplicates the wire keys in O(n log n) time and O(n) space.
        ready(Ok(self
            .permissions
            .into_iter()
            .map(|name| {
                let yes = permits(held, level, &name);
                (name, yes)
            })
            .collect()))
    }
}

/// Access API keys join the resource and action with a final dot, whereas
/// error messages use a slash. An unknown name cannot denote a held grant.
fn permits(held: PermissionSet, level: ResourceLevel, name: &str) -> bool {
    let Some((resource, action)) = name.rsplit_once('.') else {
        return false;
    };
    let (Ok(resource), Ok(action)) = (resource.parse::<Resource>(), action.parse()) else {
        return false;
    };
    resource.level() == level && held.contains(ResourcePermission { resource, action })
}

/// All management grants held by the authenticated principal.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct List {}

/// Resource names and their granted actions only.
type Actions = BTreeMap<&'static str, Vec<&'static str>>;

/// Only tenants with grants at their own resource level appear here.
#[derive(Debug, Serialize, JsonSchema)]
pub struct Grants {
    /// Organizations where the caller holds organization permissions.
    pub organizations: BTreeMap<OrganizationId, Actions>,
    /// Direct project permissions plus those inherited from the owner.
    pub projects: BTreeMap<ProjectId, Actions>,
}

impl ReadCommand for List {
    fn read(
        self,
        call: &Call<'_>,
        _: &mut ManageTx,
    ) -> impl Future<Output = crate::Result<Self::Output>> + Send {
        // This is a holder-only HTTP read. There is no principal to inspect
        // in a local operator context, even though its scope spans the instance.
        let Some(memberships) = call.memberships() else {
            return ready(Err(StoreError::Invariant(
                "permission.list requires a principal",
            )
            .into()));
        };
        let held = memberships.indexed_grants();
        let organizations = call
            .scope()
            .organizations()
            .iter()
            .filter(|org| org.is_target())
            .filter_map(|org| {
                let grants = actions(held(&org.id, None), ResourceLevel::Organization)?;
                Some((org.id.clone(), grants))
            })
            .collect();
        let projects = call
            .scope()
            .projects()
            .iter()
            .filter_map(|project| {
                let permissions = held(&project.organization, Some(&project.id));
                let grants = actions(permissions, ResourceLevel::Project)?;
                Some((project.id.clone(), grants))
            })
            .collect();
        ready(Ok(Grants {
            organizations,
            projects,
        }))
    }
}

/// A fixed-size policy table per tenant. Skip empty resources and tenants,
/// including those visible through instance standing alone.
fn actions(held: PermissionSet, level: ResourceLevel) -> Option<Actions> {
    let mut grants = Actions::new();
    for &resource in Resource::ALL {
        if resource.level() == level {
            let actions: Vec<_> = held.actions(resource).map(Action::name).collect();
            if !actions.is_empty() {
                grants.insert(resource.name(), actions);
            }
        }
    }
    (!grants.is_empty()).then_some(grants)
}
