//! `project.create`: a new project in an organization of the caller's
//! scope, under a generated Sanity-shaped id. The name is refused before
//! any store call when it is blank or longer than the Sanity CLI allows. A
//! user who creates a project joins it as its administrator in the same
//! transaction, so the project never exists without the person who asked
//! for it, and the member commands' "one administrator stays" rule holds
//! from its first commit. Unless declined, the project also starts with
//! Studio's development origin as an allowed CORS origin, with credentials
//! (Sanity's `createDefaultCorsOrigin`, decision
//! `2026-12-18-owner-decisions-resolved` F3), stored in the same
//! transaction through `cors.add`'s statement. The audit row names the
//! project, its organization, that administrator and that origin; never the
//! name (free text).
//! Human review: who may create (the catalog row's grant) and the creator's
//! membership.

use futures_util::future::BoxFuture;
use liberty_core::{ManagementLimits, Timestamp, UserId};
use liberty_store::{
    FirstMember, FirstOrigin, ManageCatalog, ProjectDraft, ProjectRow, StoreError,
};

use super::{Create, Created, Summary};
use crate::audit::{Change, Fields, Subject};
use crate::catalog::Command;
use crate::command::fields::{checked_name, user_creator};
use crate::command::members;
use crate::cors::{CorsOrigin, CorsRule, OriginError};
use crate::error::{Result, ValidationError};
use crate::policy::ProjectRole;
use crate::service::{Applied, Call, Handler, ManageTx, target_gone};

/// The role a user who creates a project holds in it.
const CREATOR_ROLE: ProjectRole = ProjectRole::Administrator;

/// The origin `sanity dev` serves Studio on, which a new project allows
/// with credentials unless the create declines it.
const DEFAULT_CORS_ORIGIN: &str = "http://localhost:3333";

impl Create {
    /// The name as stored: without surrounding spaces, not empty, within
    /// [`ManagementLimits::MAX_PROJECT_NAME_CHARS`]. Never echoes it.
    fn checked_name(&self) -> std::result::Result<&str, ValidationError> {
        checked_name(
            &self.display_name,
            "display_name",
            ManagementLimits::MAX_PROJECT_NAME_CHARS,
        )
    }

    /// The CORS rule the project starts with, if any: the default origin,
    /// through the one origin model, as `cors.add` would store it.
    fn first_cors_rule(&self) -> std::result::Result<Option<CorsRule>, ValidationError> {
        if !self.create_default_cors_origin {
            return Ok(None);
        }
        let refused = |error: OriginError| ValidationError::Field {
            field: "create_default_cors_origin",
            reason: error.to_string(),
        };
        let origin = CorsOrigin::parse(DEFAULT_CORS_ORIGIN).map_err(refused)?;
        CorsRule::new(origin, true).map(Some).map_err(refused)
    }

    /// The audit fields of the project, as planned or made.
    fn described(&self, administrator: Option<&UserId>, cors: Option<&CorsRule>) -> Fields {
        let mut fields = Fields::new().with("organizationId", &self.organization);
        if let Some(user) = administrator {
            fields = fields
                .with("administrator", user)
                .with("role", &CREATOR_ROLE);
        }
        match cors {
            Some(rule) => fields
                .with("corsOrigin", rule.origin())
                .with("allowCredentials", &rule.allow_credentials()),
            None => fields,
        }
    }
}

impl crate::service::Validate for Create {
    fn validate(&self) -> std::result::Result<(), ValidationError> {
        self.checked_name()?;
        self.first_cors_rule().map(drop)
    }
}

impl Handler for Create {
    fn subject(&self) -> Subject {
        self.target().into()
    }

    /// The caller is not known here, so a dry run plans no administrator.
    fn plan(&self) -> Result<Change> {
        let cors = self.first_cors_rule()?;
        Ok(Change::created(self.described(None, cors.as_ref())))
    }

    fn apply<'a>(
        self,
        call: &'a Call<'a>,
        tx: &'a mut ManageTx,
    ) -> BoxFuture<'a, Result<Applied<Created>>> {
        Box::pin(async move {
            let administrator = user_creator(call);
            let cors = self.first_cors_rule()?;
            let draft = ProjectDraft {
                organization: &self.organization,
                display_name: self.checked_name()?,
                first_member: administrator.as_ref().map(|user| FirstMember {
                    user,
                    role_name: CREATOR_ROLE.name(),
                }),
                first_cors_origin: cors.as_ref().map(|rule| FirstOrigin {
                    origin: rule.origin().as_str(),
                    allow_credentials: rule.allow_credentials(),
                }),
            };
            let row = ManageCatalog::create_project(tx.conn(), call.scope(), &draft)
                .await
                .map_err(target_gone)?;
            let described = self.described(administrator.as_ref(), cors.as_ref());
            let change = Change::created(described.with("id", &row.id));
            let creator = administrator.map(|user_id| members::Summary {
                user_id,
                role_name: CREATOR_ROLE.name().to_owned(),
            });
            Ok(Applied {
                output: created(row, creator)?,
                change,
            })
        })
    }
}

/// The answer for `row`, joined by `creator`.
fn created(row: ProjectRow, creator: Option<members::Summary>) -> Result<Created> {
    let at =
        Timestamp::try_from(row.created_at).map_err(|error| StoreError::InvalidStoredValue {
            column: "projects.created_at",
            value: row.id.to_string(),
            reason: error.to_string(),
        })?;
    Ok(Created {
        project: Summary {
            id: row.id,
            organization_id: row.organization,
            display_name: row.display_name,
            content_mcp_policy: row.content_mcp_policy,
        },
        created_at: at.event_text(),
        creator,
    })
}

#[cfg(test)]
mod tests {
    use super::{Create, DEFAULT_CORS_ORIGIN};

    #[test]
    fn the_default_origin_is_stored_as_written_with_credentials() {
        let create = Create {
            organization: "acme".parse().unwrap(),
            display_name: "P".to_owned(),
            create_default_cors_origin: true,
        };
        let rule = create.first_cors_rule().unwrap().unwrap();
        assert_eq!(
            rule.origin().as_str(),
            DEFAULT_CORS_ORIGIN,
            "already normalised"
        );
        assert!(rule.allow_credentials());
    }
}
