//! `token.rotate`: the calling robot replaces its own token. Only a robot
//! may (`Error::NotAnApiToken` for a user or the local operator), and only
//! one a project of its scope manages; its roles and expiry stay. The new
//! token is answered once; the old one matches no row once this commits.

use futures_util::future::BoxFuture;
use liberty_auth::RobotToken;
use liberty_store::ManageCatalog;

use super::{RobotWithToken, Rotate, TokenText};
use crate::audit::{Change, Fields, Subject};
use crate::error::{Error, Missing, Result};
use crate::principal::Principal;
use crate::service::{Applied, Call, Handler, ManageTx, target_gone};

/// The audit fields of a replaced token: that it was replaced.
fn replaced(fields: Fields) -> Fields {
    fields.with("tokenReplaced", &true)
}

impl Handler for Rotate {
    /// The caller itself: the robot is named in the change.
    fn subject(&self) -> Subject {
        Subject::Instance
    }

    fn plan(&self) -> Result<Change> {
        Ok(Change::updated(Fields::new(), replaced(Fields::new())))
    }

    fn apply<'a>(
        self,
        call: &'a Call<'a>,
        tx: &'a mut ManageTx,
    ) -> BoxFuture<'a, Result<Applied<RobotWithToken>>> {
        Box::pin(async move {
            let Some(Principal::Robot(id)) = call.principal() else {
                return Err(Error::NotAnApiToken);
            };
            let token = RobotToken::generate();
            let robot = ManageCatalog::rotate_robot(tx.conn(), call.scope(), id, &token.sha256())
                .await
                .map_err(target_gone)?
                .ok_or(Error::NotFound(Missing::Robot))?;
            let named = Fields::new().with("id", id);
            Ok(Applied {
                output: RobotWithToken {
                    robot: robot.into(),
                    token: TokenText(token),
                },
                change: Change::updated(named.clone(), replaced(named)),
            })
        })
    }
}
