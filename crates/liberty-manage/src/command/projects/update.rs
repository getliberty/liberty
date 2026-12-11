//! `project.update`: rename a project's display name. Validates the name
//! purely before store access; audit rows record only the project id and that
//! `displayNameChanged`, never free text.

use liberty_core::ManagementLimits;
use liberty_store::ManageCatalog;

use super::{Summary, Update};
use crate::audit::Fields;
use crate::command::fields::{MetadataUpdate, Updating, checked_name};
use crate::error::{Result, ValidationError};
use crate::service::{Call, ManageTx, Shaped, Validate, target_gone};

impl Update {
    fn checked_name(&self) -> std::result::Result<&str, ValidationError> {
        checked_name(
            &self.display_name,
            "display_name",
            ManagementLimits::MAX_PROJECT_NAME_CHARS,
        )
    }
}

impl Validate for Update {
    fn validate(&self) -> std::result::Result<(), ValidationError> {
        self.checked_name().map(drop)
    }
}

impl Shaped for Update {
    type Shape = Updating;
}

impl MetadataUpdate for Update {
    fn before(&self) -> Fields {
        Fields::new().with("projectId", &self.project)
    }

    fn after(&self) -> Fields {
        self.before().with("displayNameChanged", &true)
    }

    async fn apply_update(self, call: &Call<'_>, tx: &mut ManageTx) -> Result<Summary> {
        let name = self.checked_name()?;
        let row = ManageCatalog::update_project(tx.conn(), call.scope(), &self.project, name)
            .await
            .map_err(target_gone)?;
        Summary::scoped(call, row).map_err(target_gone)
    }
}
