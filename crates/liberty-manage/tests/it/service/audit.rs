//! Audit rows: written with the change in its transaction, written for
//! denials, and never carrying a secret.

use liberty_manage::{Mode, Outcome, ProjectRole};
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::fake::{FAKE_ORIGIN, FakeWrite, Lake, SECRET, http, mcp, project_member, robot};

#[sqlx::test(migrations = false)]
async fn audit_row_in_same_transaction(pool: PgPoolOptions, connect: PgConnectOptions) {
    let admin_of_p1 = project_member("p1", &[ProjectRole::Administrator]);
    let lake = Lake::new(pool, connect, &[("admin", admin_of_p1)]).await;
    let service = lake.service();
    let admin = http(&robot("admin"));
    let failing = FakeWrite {
        fail: true,
        ..FakeWrite::on("p1")
    };
    assert!(
        service
            .run(&admin, failing, Mode::Apply, None)
            .await
            .is_err()
    );
    let log = lake.log().await;
    assert!(
        log.committed.is_empty() && log.origins.is_empty(),
        "a failed apply rolls back its change and leaves no row: {log:?}"
    );

    let applied = service
        .run(&admin, FakeWrite::on("p1"), Mode::Apply, None)
        .await;
    assert!(matches!(applied, Ok(Outcome::Applied(_))), "{applied:?}");
    let log = lake.log().await;
    assert_eq!(log.origins, [format!("p1 {FAKE_ORIGIN}")]);
    assert_eq!(log.committed.len(), 1, "{log:?}");
    let row = &log.committed[0];
    assert_eq!(row.request_id, Some(admin.request_id().to_string()));
    assert_eq!(
        (row.organization_id.as_deref(), row.project_id.as_deref()),
        (Some("acme"), Some("p1"))
    );
    assert_eq!(
        (row.command.as_str(), row.target.as_str()),
        ("cors.add", "p1")
    );
}

#[sqlx::test(migrations = false)]
async fn denied_attempt_is_audited(pool: PgPoolOptions, connect: PgConnectOptions) {
    let viewer_of_p1 = project_member("p1", &[ProjectRole::Viewer]);
    let lake = Lake::new(pool, connect, &[("viewer", viewer_of_p1)]).await;
    let service = lake.service();
    let viewer = mcp(&robot("viewer"));
    for project in ["p1", "r1"] {
        let refused = service
            .run(&viewer, FakeWrite::on(project), Mode::Apply, None)
            .await;
        assert!(refused.is_err(), "{refused:?}");
    }
    let log = lake.log().await;
    assert_eq!(log.denied.len(), 2, "{log:?}");
    for row in &log.denied {
        assert_eq!(row.outcome, "denied");
        assert_eq!(
            (row.actor_kind.as_str(), row.actor_id.as_str()),
            ("robot", "viewer")
        );
        assert_eq!(
            (row.front_end.as_str(), row.command.as_str()),
            ("mcp", "cors.add")
        );
        assert_eq!(row.change, None);
    }
    assert_eq!(log.denied[0].target, "p1");
    assert_eq!(log.denied[0].project_id.as_deref(), Some("p1"));
    assert_eq!(log.denied[1].target, "r1");
    assert_eq!(
        log.denied[1].project_id, None,
        "a foreign target's tenant is not named"
    );
}

#[sqlx::test(migrations = false)]
async fn audit_never_contains_secrets(pool: PgPoolOptions, connect: PgConnectOptions) {
    let members = [
        ("admin", project_member("p1", &[ProjectRole::Administrator])),
        ("viewer", project_member("p1", &[ProjectRole::Viewer])),
    ];
    let lake = Lake::new(pool, connect, &members).await;
    let service = lake.service();
    let admin = http(&robot("admin"));
    let applied = service
        .run(&admin, FakeWrite::on("p1"), Mode::Apply, None)
        .await;
    assert!(
        matches!(&applied, Ok(Outcome::Applied(output)) if output.contains(SECRET)),
        "the command's own answer may carry it: {applied:?}"
    );
    let admin = mcp(&robot("admin"));
    let planned = service
        .run(&admin, FakeWrite::on("p1"), Mode::DryRun, None)
        .await;
    let Ok(Outcome::WouldApply(plan)) = planned else {
        panic!("{planned:?}");
    };
    let viewer = mcp(&robot("viewer"));
    for project in ["p1", "r1"] {
        let refused = service
            .run(&viewer, FakeWrite::on(project), Mode::Apply, None)
            .await;
        assert!(refused.is_err(), "{refused:?}");
    }

    let log = lake.log().await;
    assert_eq!(
        (log.committed.len(), log.denied.len()),
        (1, 2),
        "one applied, two denied"
    );
    let plan = serde_json::to_string(&plan).unwrap();
    let stored = log
        .committed
        .iter()
        .chain(&log.denied)
        .map(|row| format!("{row:?}"));
    for row in stored.chain([plan]) {
        assert!(!row.contains(SECRET), "{row}");
    }
}

#[sqlx::test(migrations = false)]
async fn activity_pages_are_private_and_reads_do_not_append_events(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    use crate::fake::operator;
    use liberty_manage::Error;

    let role = project_member("p1", &[ProjectRole::Administrator]);
    let lake = Lake::new(pool, connect, &[("tenant", role)]).await;
    let service = lake.service();
    let project = mcp(&robot("tenant"));
    let admin = operator();
    let list = async |ctx: &liberty_manage::CallContext, args| {
        service
            .run_named(ctx, "audit.list", args, Mode::Apply, None)
            .await
    };
    assert_eq!(
        list(&admin, json!({})).await.unwrap(),
        Outcome::Applied(json!([]))
    );
    service
        .run(&project, FakeWrite::on("p1"), Mode::Apply, None)
        .await
        .unwrap();
    assert!(matches!(
        list(&project, json!({})).await,
        Err(Error::Forbidden { .. })
    ));
    let first = list(&admin, json!({"limit":1})).await.unwrap();
    let Outcome::Applied(rows) = &first else {
        panic!("expected audit page")
    };
    let cursor = &rows[0]["eventId"];
    assert_eq!(rows.as_array().unwrap().len(), 1);
    assert_eq!(rows[0]["command"], "audit.list");
    assert_eq!(rows[0]["outcome"], "denied");
    assert_eq!(list(&admin, json!({"limit":1})).await.unwrap(), first);
    let Outcome::Applied(second) = list(&admin, json!({"after":cursor})).await.unwrap() else {
        panic!("expected next audit page");
    };
    check_applied_event(&second, cursor);
    assert_eq!(
        list(&admin, json!({"after":second[0]["eventId"]}))
            .await
            .unwrap(),
        Outcome::Applied(json!([]))
    );
    for args in [
        json!({"after":"bad"}),
        json!({"limit":0}),
        json!({"limit":256}),
    ] {
        assert!(list(&admin, args).await.is_err());
    }
    let log = lake.log().await;
    assert_eq!((log.committed.len(), log.denied.len()), (1, 1));
}

fn check_applied_event(second: &Value, cursor: &Value) {
    let row = &second[0];
    assert!(row["eventId"].as_str().unwrap() < cursor.as_str().unwrap());
    assert!(
        row["at"]
            .as_str()
            .unwrap()
            .parse::<liberty_core::Timestamp>()
            .is_ok()
    );
    assert_eq!(
        *second,
        json!([{
            "eventId":row["eventId"],"at":row["at"],"actorKind":"robot",
            "frontEnd":"mcp","command":"cors.add","outcome":"applied"
        }])
    );
}

#[sqlx::test(migrations = false)]
async fn activity_does_not_read_the_tenant_directory(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    use sqlx::{Connection, Executor, PgConnection};

    let lake = Lake::new(
        pool,
        connect.clone().options([("lock_timeout", "100ms")]),
        &[],
    )
    .await;
    let service = lake.service();
    let mut conn = PgConnection::connect_with(&connect).await.unwrap();
    let mut lock = conn.begin().await.unwrap();
    lock.execute("LOCK TABLE organizations, projects IN ACCESS EXCLUSIVE MODE")
        .await
        .unwrap();

    // Any directory read would have to wait for this transaction to end.
    let page = service
        .run_named(
            &crate::fake::operator(),
            "audit.list",
            json!({}),
            Mode::Apply,
            None,
        )
        .await
        .unwrap();
    assert_eq!(page, Outcome::Applied(json!([])));
    lock.rollback().await.unwrap();
}
