//! `token.delete`: deletes a robot of the caller's project, and with it its
//! token and memberships: a [`Removal`]. On the `liberty` CLI and MCP a
//! confirmation names the robot's id and is bound to the instant the robot
//! was created, read with the robot row locked
//! (`ManageCatalog::lock_robot`). Over HTTP the Sanity CLI asks the person
//! itself. As creating one, deleting a robot is bounded by the role
//! ceiling: a caller never deletes a token holding a role above its own. A
//! dry run runs the same check.
//! Human review: auth.

use std::future::{Future, ready};

use liberty_store::{LockedRobot, ManageCatalog};

use super::Delete;
use crate::audit::{Change, Fields, Subject};
use crate::command::invites::within_ceiling;
use crate::error::{Error, Missing, Result};
use crate::service::{Call, ManageTx, Removal, Removing, Shaped, target_gone};

impl Removal for Delete {
    type Locked = LockedRobot;
    type Held = ();
    const MISSING: Error = Error::NotFound(Missing::Robot);

    fn removes(&self) -> Subject {
        Subject::Robot(self.robot.clone())
    }

    fn removed(&self, _held: Option<&()>) -> Change {
        Change::deleted(Fields::new().with("id", &self.robot))
    }

    async fn lock(&self, call: &Call<'_>, tx: &mut ManageTx) -> Result<Option<LockedRobot>> {
        ManageCatalog::lock_robot(tx.conn(), call.scope(), &self.project, &self.robot)
            .await
            .map_err(target_gone)
    }

    fn created_at(locked: &LockedRobot) -> i64 {
        locked.created_at
    }

    /// The caller's ceiling admits every role the robot holds.
    fn check(
        &self,
        call: &Call<'_>,
        _tx: &mut ManageTx,
        locked: &LockedRobot,
    ) -> impl Future<Output = Result<()>> + Send {
        let admitted = locked.role_names.iter();
        ready(
            admitted
                .map(String::as_str)
                .try_for_each(|role| within_ceiling(call, role)),
        )
    }

    async fn delete(&self, call: &Call<'_>, tx: &mut ManageTx) -> Result<bool> {
        ManageCatalog::delete_robot(tx.conn(), call.scope(), &self.project, &self.robot)
            .await
            .map_err(target_gone)
    }
}

impl Shaped for Delete {
    type Shape = Removing;
}
