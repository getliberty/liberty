//! `admin.bootstrap`: how a fresh install gets its first administrator. The
//! local operator names an existing active account (`liberty user
//! create`); in one audited transaction it becomes an instance
//! administrator and an administrator of an organization (`default`, which
//! every install has, unless named), so it can sign in to Studio and the
//! console and create projects (`sanity projects create`).
//!
//! Idempotent for that account and organization: running it again changes
//! nothing more and succeeds. Once any other principal administers the
//! instance, or for an instance administrator who does not administer the
//! named organization, it is refused (`Conflict::InstanceBootstrapped`):
//! further administrators and organizations are given explicitly
//! (`liberty user grant-admin`, `liberty org add`), each audited, so no
//! `--force` exists.
//! Human review: auth.

use futures_util::future::BoxFuture;
use liberty_core::{OrganizationId, UserId};
use liberty_store::{DEFAULT_ORGANIZATION, InstanceBootstrap, ManageCatalog};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::audit::{Change, Fields, Subject};
use crate::catalog::TargetLevel;
use crate::error::{Conflict, Error, Missing, Result};
use crate::policy::OrganizationRole;
use crate::service::{Applied, Call, Handler, ManageTx};

/// `admin.bootstrap`: make an existing active account the first instance
/// administrator and an administrator of an organization.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AdminBootstrap {
    /// The account (`liberty user create` prints its id).
    pub user: UserId,
    /// The organization it administers; `default` (every install's) when
    /// absent.
    pub organization: Option<OrganizationId>,
}

/// What the bootstrap left in place.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Bootstrapped {
    /// The account.
    pub user_id: UserId,
    /// The organization it administers.
    pub organization_id: OrganizationId,
    /// Whether this call changed anything (`false`: it ran before).
    pub changed: bool,
}

/// The organization role a bootstrap gives.
const ADMINISTRATOR: OrganizationRole = OrganizationRole::Administrator;

impl AdminBootstrap {
    fn organization(&self) -> OrganizationId {
        self.organization
            .clone()
            .unwrap_or_else(|| DEFAULT_ORGANIZATION.clone())
    }
}

/// The account's standing as an audit row shows it.
fn standing(
    instance_admin: bool,
    organization: &OrganizationId,
    role: Option<OrganizationRole>,
) -> Fields {
    let fields = Fields::new()
        .with("instanceAdmin", &instance_admin)
        .with("organization", organization);
    match role {
        Some(role) => fields.with("organizationRole", &role),
        None => fields,
    }
}

impl Handler for AdminBootstrap {
    fn subject(&self) -> Subject {
        Subject::User(self.user.clone())
    }

    fn plan(&self) -> Result<Change> {
        let organization = self.organization();
        Ok(Change::updated(
            standing(false, &organization, None),
            standing(true, &organization, Some(ADMINISTRATOR)),
        ))
    }

    fn apply<'a>(
        self,
        call: &'a Call<'a>,
        tx: &'a mut ManageTx,
    ) -> BoxFuture<'a, Result<Applied<Bootstrapped>>> {
        Box::pin(async move {
            let organization = self.organization();
            let place = (&self.user, &organization, ADMINISTRATOR.name());
            let outcome =
                ManageCatalog::bootstrap_instance(tx.conn(), call.scope(), place, call.actor_id)
                    .await?;
            let (granted, previous_role) = match outcome {
                InstanceBootstrap::Done {
                    granted,
                    previous_role,
                } => (granted, previous_role),
                InstanceBootstrap::NoActiveUser => {
                    return Err(Error::NotFound(Missing::ActiveUser));
                }
                InstanceBootstrap::NoOrganization => {
                    return Err(Error::NotFound(Missing::Target(TargetLevel::Organization)));
                }
                InstanceBootstrap::Bootstrapped => {
                    return Err(Error::Conflict(Conflict::InstanceBootstrapped));
                }
            };
            let before = previous_role
                .as_deref()
                .map(OrganizationRole::from_stored)
                .transpose()?;
            if !granted && before != Some(ADMINISTRATOR) {
                // An administrator already, of another organization: the
                // error rolls the new membership back.
                return Err(Error::Conflict(Conflict::InstanceBootstrapped));
            }
            let changed = granted;
            Ok(Applied {
                change: Change::updated(
                    standing(!granted, &organization, before),
                    standing(true, &organization, Some(ADMINISTRATOR)),
                ),
                output: Bootstrapped {
                    user_id: self.user,
                    organization_id: organization,
                    changed,
                },
            })
        })
    }
}
