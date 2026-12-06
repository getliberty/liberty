//! Domain types for the robot-backed [`Tokens`](super::Tokens) catalog facade.

use liberty_core::{ProjectId, RobotId, Timestamp};

/// An active (unexpired) robot token resolved for one project, without its digest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredToken {
    /// Robot id (`robots.robot_id`).
    pub id: RobotId,
    /// Project the token was resolved for.
    pub project: ProjectId,
    /// Its role names on `project`: its direct membership there.
    pub roles: Vec<String>,
    /// Creator-assigned label.
    pub label: String,
    /// Expiry instant (`None` = never expires).
    pub expires_at: Option<Timestamp>,
}
