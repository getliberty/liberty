//! `access_request.create`, `.mine` and `.state`: who may ask, how often,
//! and what each answer says.

use liberty_core::ManagementLimits;
use liberty_manage::access_requests::{Create, Eligibility, Mine, RequestKind, RequestStatus};
use liberty_manage::{Conflict, Error, Missing, Requirement, TargetLevel};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::{age, ask, join, lake, run, state};
use crate::fake::{add_user, http, refused, robot};

#[sqlx::test(migrations = false)]
async fn access_request_create_then_mine_then_state(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let ann = http(&add_user(&lake, "ann", "ann@example.test").await);
    assert_eq!(state(&service, &ann, "p1").await, Eligibility::Eligible);
    assert_eq!(
        state(&service, &ann, "absent").await,
        Eligibility::ResourceNotAvailable
    );

    let asked = ask(&service, &ann, "p1", RequestKind::Access)
        .await
        .unwrap();
    assert_eq!(asked.status, RequestStatus::Pending);
    assert_eq!(asked.requested_by.as_str(), "ann");
    assert_eq!(asked.updated_by, "ann");
    assert_eq!(asked.note.as_deref(), Some("secret note"));
    assert_eq!(state(&service, &ann, "p1").await, Eligibility::Pending);
    assert_eq!(state(&service, &ann, "p2").await, Eligibility::Eligible);
    assert_eq!(
        run(&service, &ann, Mine {}).await.unwrap(),
        std::slice::from_ref(&asked)
    );
    let bob = http(&add_user(&lake, "bob", "bob@example.test").await);
    assert!(
        run(&service, &bob, Mine {}).await.unwrap().is_empty(),
        "self only"
    );

    join(&lake, "p2", "ann", "viewer").await;
    assert_eq!(
        state(&service, &ann, "p2").await,
        Eligibility::AlreadyMember
    );

    let log = lake.log().await;
    let [row] = log.committed.as_slice() else {
        panic!("one audit row: {log:?}");
    };
    assert_eq!(row.command, "access_request.create");
    assert_eq!(row.target, asked.id.as_str());
    let change = row.change.as_deref().unwrap();
    assert!(
        change.contains("pending") && change.contains("p1"),
        "{change}"
    );
    assert!(
        !change.contains("secret"),
        "never the note or URL: {change}"
    );
}

#[sqlx::test(migrations = false)]
async fn access_request_duplicates_and_recent_declines_conflict(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let ann = http(&add_user(&lake, "ann", "ann@example.test").await);
    let first = ask(&service, &ann, "p1", RequestKind::Access)
        .await
        .unwrap();
    let again = ask(&service, &ann, "p1", RequestKind::Access).await;
    refused(again, |e| {
        matches!(e, Error::Conflict(Conflict::RequestPending))
    });

    // Two weeks on, the pending request is stale: asking renews it.
    age(&lake, "ann", 15).await;
    assert_eq!(state(&service, &ann, "p1").await, Eligibility::Eligible);
    let renewed = ask(&service, &ann, "p1", RequestKind::Access)
        .await
        .unwrap();
    assert_ne!(renewed.id, first.id);
    assert_eq!(state(&service, &ann, "p1").await, Eligibility::Pending);

    sqlx::query("UPDATE access_requests SET status = 'declined' WHERE requested_by = 'ann'")
        .execute(lake.pool())
        .await
        .unwrap();
    assert_eq!(
        state(&service, &ann, "p1").await,
        Eligibility::RecentlyDeclined
    );
    let declined = ask(&service, &ann, "p1", RequestKind::Access).await;
    refused(declined, |e| {
        matches!(e, Error::Conflict(Conflict::RequestDeclined))
    });
    age(&lake, "ann", 15).await;
    assert_eq!(state(&service, &ann, "p1").await, Eligibility::Eligible);
}

#[sqlx::test(migrations = false)]
async fn access_request_role_needs_membership_and_access_refuses_it(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let ann = http(&add_user(&lake, "ann", "ann@example.test").await);
    let outsider = ask(&service, &ann, "p1", RequestKind::Role).await;
    refused(outsider, |e| {
        matches!(e, Error::Conflict(Conflict::RequesterNotMember))
    });
    join(&lake, "p1", "ann", "viewer").await;
    let member = ask(&service, &ann, "p1", RequestKind::Access).await;
    refused(member, |e| {
        matches!(e, Error::Conflict(Conflict::RequesterIsMember))
    });
    let asked = ask(&service, &ann, "p1", RequestKind::Role).await.unwrap();
    assert_eq!(asked.requested_role.as_deref(), Some("editor"));

    let mut unknown = Create::new("p2".parse().unwrap(), RequestKind::Role);
    unknown.requested_role = Some("no-such-role".to_owned());
    join(&lake, "p2", "ann", "viewer").await;
    let unknown = run(&service, &ann, unknown).await;
    refused(unknown, |e| matches!(e, Error::NotFound(Missing::Role)));
    let absent = ask(&service, &ann, "absent", RequestKind::Access).await;
    refused(absent, |e| {
        matches!(e, Error::NotFound(Missing::Target(TargetLevel::Project)))
    });
}

#[sqlx::test(migrations = false)]
async fn access_request_limit_counts_live_pending_requests(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let ann = http(&add_user(&lake, "ann", "ann@example.test").await);
    let limit = ManagementLimits::MAX_PENDING_ACCESS_REQUESTS;
    for n in 0..limit {
        sqlx::query("INSERT INTO projects (project_id, organization_id, display_name) VALUES ($1, 'acme', $1)")
            .bind(format!("q{n}"))
            .execute(lake.pool())
            .await
            .unwrap();
        ask(&service, &ann, &format!("q{n}"), RequestKind::Access)
            .await
            .unwrap();
    }
    let over = ask(&service, &ann, "p1", RequestKind::Access).await;
    refused(
        over,
        |e| matches!(e, Error::TooManyPending { limit } if *limit == ManagementLimits::MAX_PENDING_ACCESS_REQUESTS),
    );
    assert_eq!(Error::TooManyPending { limit }.http_status(), 429);
    age(&lake, "ann", 15).await;
    ask(&service, &ann, "p1", RequestKind::Access)
        .await
        .unwrap();
}

#[sqlx::test(migrations = false)]
async fn access_request_robots_and_bad_text_are_refused(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let admin = http(&robot("admin"));
    let robot_asks = ask(&service, &admin, "p2", RequestKind::Access).await;
    let holder = |e: &Error| {
        matches!(
            e,
            Error::Forbidden {
                missing: Requirement::Holder
            }
        )
    };
    refused(robot_asks, holder);
    refused(run(&service, &admin, Mine {}).await, holder);

    let ann = http(&add_user(&lake, "ann", "ann@example.test").await);
    let mut long = Create::new("p1".parse().unwrap(), RequestKind::Access);
    long.note = Some("é".repeat(ManagementLimits::MAX_ACCESS_REQUEST_NOTE_CHARS + 1));
    refused(run(&service, &ann, long).await, |e| {
        matches!(e, Error::Invalid(_))
    });
    let mut fits = Create::new("p1".parse().unwrap(), RequestKind::Access);
    fits.note = Some("é".repeat(ManagementLimits::MAX_ACCESS_REQUEST_NOTE_CHARS));
    let mut nul = Create::new("p2".parse().unwrap(), RequestKind::Access);
    nul.note = Some("a\0b".to_owned());
    refused(run(&service, &ann, nul).await, |e| {
        matches!(e, Error::Invalid(_))
    });
    let mut url = Create::new("p2".parse().unwrap(), RequestKind::Access);
    url.request_url = Some("https://x.test/\n".to_owned());
    refused(run(&service, &ann, url).await, |e| {
        matches!(e, Error::Invalid(_))
    });
    let mut no_role = Create::new("p2".parse().unwrap(), RequestKind::Role);
    no_role.requested_role = None;
    refused(run(&service, &ann, no_role).await, |e| {
        matches!(e, Error::Invalid(_))
    });
    run(&service, &ann, fits).await.unwrap();
}
