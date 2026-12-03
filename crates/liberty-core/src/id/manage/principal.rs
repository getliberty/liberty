//! [`PrincipalId`]: a stored actor's typed identifier — either a human user
//! (`public.users`) or a robot (`public.robots`). Shared by `liberty-store`,
//! `liberty-auth` and `liberty-manage` so none translates between twin
//! enums or parses `"robot-"` prefixes.

use super::segment::{RobotId, UserId};

/// A stored actor: either a human user or a robot.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum PrincipalId {
    /// A human user (`public.users`).
    User(UserId),
    /// A robot (`public.robots`).
    Robot(RobotId),
}

impl PrincipalId {
    /// The underlying stored id (without any data-plane `"robot-"` prefix),
    /// as used in audit logs and database lookups.
    pub fn id(&self) -> &str {
        match self {
            Self::User(user) => user.as_str(),
            Self::Robot(robot) => robot.as_str(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::PrincipalId;

    #[test]
    fn principal_id_returns_its_stored_identifier() {
        let user = PrincipalId::User("u-alice".parse().unwrap());
        let robot = PrincipalId::Robot("r-deploy".parse().unwrap());
        assert_eq!(user.id(), "u-alice");
        assert_eq!(robot.id(), "r-deploy");
        assert_ne!(user, robot);
    }
}
