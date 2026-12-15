//! Credentials made straight in the store, for tests that need one but are
//! not about how it is made: [`seed_robot_token`]. The product makes robots
//! only through the `token.*` management commands (policy and audit); the
//! tests of those commands use them.

use liberty_auth::RobotToken;
use liberty_core::{ProjectId, RobotId};
use liberty_store::{NewRobot, RobotResourceKind, Store};

/// A robot of `project` labelled `label` holding `role` there, and its
/// token. Its id is `seed-` and the first 16 hex digits of the token's
/// digest, so two seeded robots never share one.
pub async fn seed_robot_token(
    store: &Store,
    project: &ProjectId,
    role: &str,
    label: &str,
) -> (RobotId, RobotToken) {
    let token = RobotToken::generate();
    let digest = token.sha256();
    let head: [u8; 8] = digest[..8].try_into().expect("a digest has 32 bytes");
    let id: RobotId = format!("seed-{:016x}", u64::from_be_bytes(head))
        .parse()
        .expect("a seeded robot id is a valid robot id");
    let robot = NewRobot {
        id: &id,
        label,
        token_sha256: &digest,
        created_by: "<seed>",
        expires_at: None,
        managed_by_kind: RobotResourceKind::Project,
        managed_by_id: project.as_str(),
    };
    store
        .access()
        .robots()
        .create(robot)
        .await
        .expect("seeding a robot: does its project exist?");
    store
        .access()
        .robot_memberships()
        .upsert(&id, RobotResourceKind::Project, project.as_str(), &[role])
        .await
        .expect("seeding a robot's role: does the project have it?");
    (id, token)
}
