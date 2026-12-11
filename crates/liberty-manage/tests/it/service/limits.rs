//! Rate limits per principal, per client address and per effect class.

use std::time::Duration;

use liberty_core::ManagementLimits;
use liberty_manage::{CallContext, Error, Mode, ProjectRole};
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::fake::{FakeWrite, Lake, http_from, project_member, robot};

#[sqlx::test(migrations = false)]
async fn rate_limit_per_principal_and_effect_class(pool: PgPoolOptions, connect: PgConnectOptions) {
    // Each write adds one origin, so the two that apply go to two projects.
    let admin = |project| project_member(project, &[ProjectRole::Administrator]);
    let members = [("a", admin("p1")), ("b", admin("p2")), ("c", admin("p1"))];
    let lake = Lake::new(pool, connect, &members).await;
    let limits = ManagementLimits {
        window: Duration::from_secs(3600),
        writes: 1,
        ..ManagementLimits::DEFAULT
    };
    let service = lake.service_with(limits);
    let at = |id: &str, host: u8| -> CallContext {
        http_from(&robot(id), Some([10, 0, 0, host].into()))
    };
    let write = |ctx: CallContext, project: &'static str| {
        let service = &service;
        async move {
            service
                .run(&ctx, FakeWrite::on(project), Mode::Apply, None)
                .await
        }
    };
    assert!(write(at("a", 1), "p1").await.is_ok());
    let limited = write(at("a", 2), "p1").await;
    let Err(Error::RateLimited { retry_after }) = limited else {
        panic!("{limited:?}");
    };
    assert!(retry_after > Duration::ZERO && retry_after <= Duration::from_secs(3600));
    assert_eq!(Error::RateLimited { retry_after }.http_status(), 429);
    let read = service
        .run_named(
            &at("a", 1),
            "hook.messages",
            json!({"project": "p1", "hook": "h1"}),
            Mode::Apply,
            None,
        )
        .await;
    assert!(
        matches!(read, Err(Error::NotFound(_))),
        "reads count apart (the read runs, and finds no hook h1): {read:?}"
    );
    let shared_address = write(at("c", 1), "p1").await;
    assert!(
        matches!(shared_address, Err(Error::RateLimited { .. })),
        "the client address has its own quota: {shared_address:?}"
    );
    assert!(write(at("b", 3), "p2").await.is_ok());
    assert!(
        matches!(
            write(at("c", 4), "p1").await,
            Err(Error::RateLimited { .. })
        ),
        "c's refused call counted against c"
    );
}
