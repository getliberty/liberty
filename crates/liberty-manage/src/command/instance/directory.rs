//! `user.list` exposes human account profiles only to instance administrators.
//! Human review required for authorization and account privacy.

mod invitations;

pub use invitations::{AdminIssued, CancelAdminInvite, InviteAdmin};

use crate::command::fields;
use crate::{Applied, Change, Error, Fields, Handler, Missing, Subject};
use futures_util::future::BoxFuture;
use std::num::NonZeroU8;

use liberty_core::{EmailAddress, ManagementLimits, Timestamp, UserId};
use liberty_store::{DirectoryUser, ManageCatalog};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::error::ValidationError;
use crate::service::{Call, ManageTx, ReadCommand, Validate, page_limit};

/// Search human accounts in ascending user ID order.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct UserList {
    /// Resume after this user ID.
    pub after: Option<UserId>,
    /// Maximum number of accounts to return.
    pub limit: Option<NonZeroU8>,
    /// Restrict results to accounts with an instance administrator grant.
    #[serde(default)]
    pub admins_only: bool,
    /// Case-insensitive literal substring of the ID, email or display name.
    #[schemars(length(max = EmailAddress::MAX_BYTES))]
    pub search: Option<String>,
}

impl Validate for UserList {
    fn validate(&self) -> Result<(), ValidationError> {
        if let Some(search) = &self.search
            && (search.contains('\0') || search.chars().nth(EmailAddress::MAX_BYTES).is_some())
        {
            return Err(ValidationError::Field {
                field: "search",
                reason: format!(
                    "use at most {} characters without NUL",
                    EmailAddress::MAX_BYTES
                ),
            });
        }
        Ok(())
    }
}

/// Human account details, including any current instance grant.
#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct UserSummary {
    /// Stable account ID and page cursor.
    pub user_id: UserId,
    /// Display name.
    pub name: String,
    /// Account address.
    pub email: String,
    /// Creation time in UTC.
    #[schemars(extend("format" = "date-time"))]
    pub created_at: String,
    /// Deactivation time in UTC, absent while active.
    pub disabled_at: Option<String>,
    /// Whether this account holds an instance grant, independent of activation.
    pub instance_admin: bool,
    /// Current administrator grant time in UTC.
    pub granted_at: Option<String>,
    /// Actor responsible for that grant.
    pub granted_by: Option<String>,
    /// Direct organization memberships.
    pub organization_count: i64,
    /// Direct project memberships.
    pub project_count: i64,
}

impl From<DirectoryUser> for UserSummary {
    fn from(row: DirectoryUser) -> Self {
        Self {
            user_id: row.user_id,
            name: row.name,
            email: row.email,
            created_at: row.created_at.event_text(),
            disabled_at: row.disabled_at.map(Timestamp::event_text),
            instance_admin: row.granted_at.is_some(),
            granted_at: row.granted_at.map(Timestamp::event_text),
            granted_by: row.granted_by,
            organization_count: row.organization_count,
            project_count: row.project_count,
        }
    }
}

impl ReadCommand for UserList {
    async fn read(self, call: &Call<'_>, tx: &mut ManageTx) -> crate::Result<Self::Output> {
        let search = self
            .search
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let users = ManageCatalog::user_page(
            tx.conn(),
            call.scope(),
            self.after.as_ref(),
            self.admins_only,
            search,
            page_limit(self.limit),
        )
        .await?;
        Ok(users.into_iter().map(UserSummary::from).collect())
    }
}

/// Replace a human account's display name, leaving its login address alone.
#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RenameUser {
    /// Stable account identifier.
    pub user: UserId,
    /// New display name.
    #[schemars(length(min = 1, max = ManagementLimits::MAX_USER_NAME_CHARS))]
    pub name: String,
}

impl Validate for RenameUser {
    fn validate(&self) -> std::result::Result<(), ValidationError> {
        fields::checked_name(&self.name, "name", ManagementLimits::MAX_USER_NAME_CHARS)?;
        if self.name.chars().any(char::is_control) {
            return Err(ValidationError::Field {
                field: "name",
                reason: "remove control characters".into(),
            });
        }
        Ok(())
    }
}

fn name_change(changed: bool) -> Change {
    Change::updated(
        Fields::new(),
        Fields::new().with("displayNameUpdated", &changed),
    )
}

impl Handler for RenameUser {
    fn subject(&self) -> Subject {
        Subject::User(self.user.clone())
    }

    fn plan(&self) -> crate::Result<Change> {
        Ok(name_change(true))
    }

    fn apply<'a>(
        mut self,
        call: &'a Call<'a>,
        tx: &'a mut ManageTx,
    ) -> BoxFuture<'a, crate::Result<Applied<Self>>> {
        Box::pin(async move {
            self.name = self.name.trim().to_owned();
            let previous =
                ManageCatalog::rename_user(tx.conn(), call.scope(), &self.user, &self.name)
                    .await?
                    .ok_or(Error::NotFound(Missing::User))?;
            let change = name_change(previous != self.name);
            Ok(Applied {
                output: self,
                change,
            })
        })
    }
}
