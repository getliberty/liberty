//! Schema reads use live, direct roles even under broader management standing.

use liberty_core::ManagementLimits;
use liberty_manage::{
    Authenticated, CallContext, ClientKey, Error, Mode, Outcome, Principal, RequestId, Service,
};
use liberty_store::RobotResourceKind;
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::{admin_robot, authenticate, human_admin, store};

#[sqlx::test(migrations = false)]
async fn direct_developer_schema_reads_exclude_robots_and_end_on_downgrade(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect).await;
    let service = Service::for_store(&store, ManagementLimits::DEFAULT).unwrap();
    let user = human_admin(&store).await;
    let Principal::User(id) = user.principal() else {
        panic!("expected user")
    };
    let token = admin_robot(&store, &"acme".parse().unwrap()).await;
    let robot = authenticate(&store, token).await;
    let Principal::Robot(robot_id) = robot.principal() else {
        panic!("expected robot")
    };
    let access = store.access();
    access
        .robot_memberships()
        .upsert(robot_id, RobotResourceKind::Project, "p1", &["developer"])
        .await
        .unwrap();
    let project = "p1".parse().unwrap();
    let members = access.memberships();
    for (command, input, empty) in [
        (
            "schema.list",
            json!({"project":"p1","dataset":"production"}),
            json!([]),
        ),
        (
            "schema.get",
            json!({"project":"p1","dataset":"production","id":"_.schemas.default"}),
            json!(null),
        ),
    ] {
        let run = async |caller: &Authenticated| {
            let ctx = CallContext::mcp(caller.clone(), RequestId::new(), ClientKey::LOCAL);
            service
                .run_named(&ctx, command, input.clone(), Mode::Apply, None)
                .await
        };
        assert!(matches!(run(&robot).await, Err(Error::Forbidden { .. })));
        members.upsert(&project, id, "developer").await.unwrap();
        assert_eq!(run(&user).await.unwrap(), Outcome::Applied(empty));
        members.upsert(&project, id, "editor").await.unwrap();
        assert!(matches!(run(&user).await, Err(Error::Forbidden { .. })));
    }
}
