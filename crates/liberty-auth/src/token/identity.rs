//! The identity a robot token proves: a robot-prefixed user (never taken
//! for a person) with the robot's roles on the project. Human review: auth.

use liberty_core::RobotId;

use super::roles::resolve_roles;
use crate::authenticator::AuthError;
use crate::identity::{Identity, User};

/// The login provider of a robot token's identity (`/users/me`).
pub(crate) const TOKEN_PROVIDER: &str = "liberty-token";

/// How every robot-token user id starts (then the robot's id), so one can
/// never be taken for a human user's id: the server refuses a dev user id with
/// this prefix.
pub const TOKEN_USER_PREFIX: &str = "robot-";

/// Build the same namespaced identity for effective and direct robot roles.
pub(crate) fn robot_identity(
    id: &RobotId,
    label: String,
    roles: &[String],
) -> Result<Identity, AuthError> {
    let (role, role_names) = resolve_roles(roles)?;
    Ok(Identity {
        user: Some(User::robot(id.clone(), label)),
        role,
        role_names,
    })
}
