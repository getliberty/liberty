//! A target outside the caller's tenancy is answered like a missing one,
//! at the same cost; a command runs only on its caller's scope.

mod discovery;

use liberty_manage::{
    CallContext, Error, Missing, Mode, Outcome, ProjectRole, Requirement, Service, TargetLevel,
    projects,
};
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::fake::{
    CORS_CREATE, FakeWrite, Lake, http, mcp, operator, organization_admin, project_member, robot,
};

/// Runs `cmd` and answers its error text, the port calls it made, and the
/// audit rows it wrote (without their request ids).
async fn refused(
    service: &Service,
    lake: &Lake,
    ctx: &CallContext,
    name: &str,
    input: Value,
) -> (String, Vec<&'static str>, usize) {
    let answer = service.run_named(ctx, name, input, Mode::Apply, None).await;
    let Err(error @ Error::NotFound(_)) = answer else {
        panic!("{name}: {answer:?}");
    };
    let log = lake.log().await;
    (error.to_string(), log.calls, log.denied.len())
}

#[sqlx::test(migrations = false)]
async fn foreign_target_is_not_found_not_forbidden(pool: PgPoolOptions, connect: PgConnectOptions) {
    let admin_of_p1 = project_member("p1", &[ProjectRole::Administrator]);
    let lake = Lake::new(pool, connect, &[("admin", admin_of_p1)]).await;
    let service = lake.service();
    let admin = mcp(&robot("admin"));
    let foreign = service
        .run(&admin, FakeWrite::on("r1"), Mode::Apply, None)
        .await;
    let missing = service
        .run(&admin, FakeWrite::on("nosuch"), Mode::Apply, None)
        .await;
    for answer in [&foreign, &missing] {
        assert!(
            matches!(
                answer,
                Err(Error::NotFound(Missing::Target(TargetLevel::Project)))
            ),
            "{answer:?}"
        );
    }
    assert_eq!(
        foreign.unwrap_err().to_string(),
        missing.unwrap_err().to_string()
    );
    let log = lake.log().await;
    assert_eq!(log.committed, []);
    assert_eq!(log.origins, Vec::<String>::new());
}

#[sqlx::test(migrations = false)]
async fn foreign_and_missing_targets_cost_the_same_port_calls(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let admin_of_p1 = project_member("p1", &[ProjectRole::Administrator]);
    let lake = Lake::new(pool, connect, &[("admin", admin_of_p1)]).await;
    let service = lake.service();
    let admin = mcp(&robot("admin"));
    let mut denied = 0;
    for (name, mut input) in [
        ("project.get", json!({})),
        ("dataset.list", json!({})),
        ("member.list", json!({})),
        ("cors.list", json!({})),
        (
            "dataset.edit",
            json!({"dataset":"production","acl_mode":"private"}),
        ),
        ("schema.list", json!({"dataset":"production"})),
        (
            "schema.get",
            json!({"dataset":"production","id":"_.schemas.default"}),
        ),
    ] {
        input["project"] = json!("r1");
        let foreign = input.clone();
        input["project"] = json!("nosuch");
        let missing = input;
        let foreign = refused(&service, &lake, &admin, name, foreign).await;
        let missing = refused(&service, &lake, &admin, name, missing).await;
        denied += 2;
        assert_eq!((&foreign.0, &foreign.1), (&missing.0, &missing.1), "{name}");
        assert_eq!(missing.1, ["memberships"], "{name}");
        assert_eq!(missing.2, denied, "each refusal is audited: {name}");
    }
}

#[sqlx::test(migrations = false)]
async fn project_admin_is_scoped_to_its_project(pool: PgPoolOptions, connect: PgConnectOptions) {
    let members = [
        ("admin", project_member("p1", &[ProjectRole::Administrator])),
        ("org-admin", organization_admin("acme")),
    ];
    let lake = Lake::new(pool, connect, &members).await;
    let service = lake.service();
    let admin = http(&robot("admin"));
    let own = service
        .run(&admin, FakeWrite::on("p1"), Mode::Apply, None)
        .await;
    assert!(matches!(own, Ok(Outcome::Applied(_))), "{own:?}");
    let sibling = service
        .run(&admin, FakeWrite::on("p2"), Mode::Apply, None)
        .await;
    assert!(matches!(sibling, Err(Error::NotFound(_))), "{sibling:?}");
    let organization = service
        .run_named(
            &admin,
            "org.update",
            json!({"organization": "acme", "name": "Renamed"}),
            Mode::Apply,
            None,
        )
        .await;
    assert!(
        matches!(
            organization,
            Err(Error::NotFound(Missing::Target(TargetLevel::Organization)))
        ),
        "an organization seen only through a project is not a target: {organization:?}"
    );

    let org_admin = http(&robot("org-admin"));
    let sees_project = service
        .run(&org_admin, FakeWrite::on("p2"), Mode::Apply, None)
        .await;
    assert!(
        matches!(
            sees_project,
            Err(Error::Forbidden {
                missing: Requirement::Grant(CORS_CREATE)
            })
        ),
        "an organization administrator sees every project of it, without CORS grants: {sees_project:?}"
    );
}

/// The handler gets the caller's scope and grants, not the instance's: a
/// list run as A holds only what A may see.
#[sqlx::test(migrations = false)]
async fn a_list_run_as_a_holds_only_a(pool: PgPoolOptions, connect: PgConnectOptions) {
    let members = [
        ("a", project_member("p1", &[ProjectRole::Viewer])),
        ("b", project_member("r1", &[ProjectRole::Administrator])),
        ("org-admin", organization_admin("acme")),
    ];
    let lake = Lake::new(pool, connect, &members).await;
    let service = lake.service();
    let list = async |ctx: CallContext| match service
        .run(&ctx, projects::List::default(), Mode::Apply, None)
        .await
    {
        Ok(Outcome::Applied(listed)) => listed
            .into_iter()
            .map(|p| p.id.to_string())
            .collect::<Vec<_>>(),
        other => panic!("{other:?}"),
    };
    assert_eq!(list(http(&robot("a"))).await, ["p1"]);
    assert_eq!(list(mcp(&robot("b"))).await, ["r1"]);
    assert_eq!(list(http(&robot("org-admin"))).await, ["p1", "p2"]);
    assert_eq!(list(http(&robot("stranger"))).await, Vec::<String>::new());
    assert_eq!(list(operator()).await, ["p1", "p2", "r1"]);
    assert_eq!(lake.log().await.committed, [], "a read writes no audit row");
}
