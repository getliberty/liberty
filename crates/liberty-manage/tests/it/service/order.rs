//! The pipeline runs limit → scope → authorize → validate → apply.

use liberty_core::ManagementLimits;
use liberty_manage::{Error, Missing, Mode, ProjectRole, Requirement, TargetLevel};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::fake::{CORS_CREATE, FakeWrite, Lake, http, project_member, robot};

/// Each stage refuses before the next one runs: with every stage set to
/// fail, the error names the earliest, and fixing it reveals the next.
#[sqlx::test(migrations = false)]
async fn pipeline_order_is_limit_scope_authorize_validate_apply(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let members = [
        ("viewer", project_member("p1", &[ProjectRole::Viewer])),
        ("admin", project_member("p1", &[ProjectRole::Administrator])),
    ];
    let lake = Lake::new(pool, connect, &members).await;
    let one_write = ManagementLimits {
        writes: 1,
        ..ManagementLimits::DEFAULT
    };
    let limited = lake.service_with(one_write);
    let admin = http(&robot("admin"));
    let invalid_write = FakeWrite {
        invalid: true,
        ..FakeWrite::on("p1")
    };
    let spent = limited.run(&admin, invalid_write, Mode::Apply, None).await;
    assert!(
        matches!(spent, Err(Error::Invalid(_))),
        "a refused call counts: {spent:?}"
    );
    let before = lake.log().await;
    let failing_everywhere = || FakeWrite {
        invalid: true,
        fail: true,
        ..FakeWrite::on("r1")
    };
    let refused = limited
        .run(&admin, failing_everywhere(), Mode::Apply, None)
        .await;
    assert!(
        matches!(refused, Err(Error::RateLimited { .. })),
        "{refused:?}"
    );
    let after = lake.log().await;
    assert!(
        after.calls.is_empty() && after.denied.len() == before.denied.len(),
        "a limited call reaches no store"
    );

    let service = lake.service();
    let viewer = http(&robot("viewer"));
    let foreign = service
        .run(&viewer, failing_everywhere(), Mode::Apply, None)
        .await;
    assert!(
        matches!(
            foreign,
            Err(Error::NotFound(Missing::Target(TargetLevel::Project)))
        ),
        "{foreign:?}"
    );
    let forbidden = FakeWrite {
        project: "p1".parse().unwrap(),
        ..failing_everywhere()
    };
    let forbidden = service.run(&viewer, forbidden, Mode::Apply, None).await;
    assert!(
        matches!(
            forbidden,
            Err(Error::Forbidden {
                missing: Requirement::Grant(CORS_CREATE)
            })
        ),
        "{forbidden:?}"
    );
    let invalid = FakeWrite {
        project: "p1".parse().unwrap(),
        ..failing_everywhere()
    };
    let invalid = service.run(&admin, invalid, Mode::Apply, None).await;
    assert!(matches!(invalid, Err(Error::Invalid(_))), "{invalid:?}");
    let failed = FakeWrite {
        fail: true,
        ..FakeWrite::on("p1")
    };
    let failed = service.run(&admin, failed, Mode::Apply, None).await;
    assert!(
        matches!(failed, Err(Error::NotFound(Missing::CorsOrigin))),
        "{failed:?}"
    );
    let log = lake.log().await;
    let denied: Vec<_> = log.denied.iter().map(|row| row.target.as_str()).collect();
    assert_eq!(
        denied,
        ["r1", "p1"],
        "the foreign and the forbidden call are audited; invalid input is not"
    );
    assert_eq!(log.calls, ["memberships"; 4]);
    assert!(
        log.committed.is_empty() && log.origins.is_empty(),
        "the failed apply rolled back its change: {log:?}"
    );
}
