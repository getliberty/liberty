//! `token.create`: a robot in the caller's project and its token. The
//! input is refused before any store call when the label is empty or too
//! long, a role is not a token role or is named twice, or the expiry is not
//! RFC 3339; a role above the caller's own is `Error::AboveRoleCeiling`,
//! in a dry run too.
//! The token is generated only when the change applies (a dry run plans
//! none) and answered once; the audit row names the robot and its roles.

use std::collections::HashSet;

use futures_util::future::{BoxFuture, ready};
use liberty_auth::{RobotToken, Role};
use liberty_core::{ManagementLimits, Timestamp};
use liberty_store::{ManageCatalog, RobotDraft};

use super::{Create, RobotWithToken, TokenText, described, project_role};
use crate::audit::{Change, Subject};
use crate::command::invites::within_ceiling;
use crate::error::{Result, ValidationError};
use crate::policy::ProjectRole;
use crate::service::{Applied, Call, Handler, ManageTx, target_gone};

/// Why `field` is refused; never echoes the value.
fn refused(field: &'static str, reason: impl Into<String>) -> ValidationError {
    ValidationError::Field {
        field,
        reason: reason.into(),
    }
}

impl Create {
    /// The label as stored: without surrounding spaces, non-empty, within
    /// [`ManagementLimits::MAX_ROBOT_LABEL_CHARS`].
    fn checked_label(&self) -> std::result::Result<&str, ValidationError> {
        let label = self.label.trim();
        if label.is_empty() {
            return Err(refused("label", "must not be empty"));
        }
        let max = ManagementLimits::MAX_ROBOT_LABEL_CHARS;
        if label.chars().count() > max {
            return Err(refused(
                "label",
                format!("must be at most {max} characters"),
            ));
        }
        Ok(label)
    }

    /// The roles as built-in project roles: at least one, each a token
    /// role, none twice.
    fn checked_roles(&self) -> std::result::Result<Vec<ProjectRole>, ValidationError> {
        if self.roles.is_empty() {
            return Err(refused("roles", "name at least one role"));
        }
        let mut seen = HashSet::with_capacity(self.roles.len());
        self.roles
            .iter()
            .map(|name| {
                let role = name
                    .parse::<Role>()
                    .ok()
                    .and_then(project_role)
                    .ok_or_else(|| refused("roles", "use administrator, editor or viewer"))?;
                if seen.insert(role) {
                    Ok(role)
                } else {
                    Err(refused("roles", "name each role once"))
                }
            })
            .collect()
    }

    /// The check step: the roles, each within the caller's role ceiling.
    fn assignable_roles(&self, call: &Call<'_>) -> Result<Vec<ProjectRole>> {
        let roles = self.checked_roles()?;
        for role in &roles {
            within_ceiling(call, role.name())?;
        }
        Ok(roles)
    }

    /// The expiry, when one is given.
    fn checked_expiry(&self) -> std::result::Result<Option<Timestamp>, ValidationError> {
        self.expires_at
            .as_deref()
            .map(|text| {
                text.parse::<Timestamp>()
                    .map_err(|error| refused("expires_at", error.to_string()))
            })
            .transpose()
    }
}

impl crate::service::Validate for Create {
    fn validate(&self) -> std::result::Result<(), ValidationError> {
        self.checked_label()?;
        self.checked_roles()?;
        self.checked_expiry()?;
        Ok(())
    }
}

impl Handler for Create {
    fn subject(&self) -> Subject {
        Subject::Robot(self.id().clone())
    }

    fn plan(&self) -> Result<Change> {
        Ok(Change::created(described(
            self.id(),
            &self.checked_roles()?,
        )))
    }

    fn preview<'a>(
        &'a self,
        call: &'a Call<'a>,
        _tx: &'a mut ManageTx,
    ) -> BoxFuture<'a, Result<Change>> {
        Box::pin(ready(self.assignable_roles(call).and_then(|_| self.plan())))
    }

    fn apply<'a>(
        self,
        call: &'a Call<'a>,
        tx: &'a mut ManageTx,
    ) -> BoxFuture<'a, Result<Applied<RobotWithToken>>> {
        Box::pin(async move {
            let roles = self.assignable_roles(call)?;
            let role_names: Vec<&str> = roles.iter().map(|role| role.name()).collect();
            let token = RobotToken::generate();
            let draft = RobotDraft {
                id: self.id(),
                label: self.checked_label()?,
                token_sha256: &token.sha256(),
                created_by: call.actor_id,
                expires_at: self.checked_expiry()?,
                role_names: &role_names,
            };
            let robot = ManageCatalog::create_robot(tx.conn(), call.scope(), &self.project, draft)
                .await
                .map_err(target_gone)?;
            Ok(Applied {
                output: RobotWithToken {
                    robot: robot.into(),
                    token: TokenText(token),
                },
                change: Change::created(described(self.id(), &roles)),
            })
        })
    }
}
