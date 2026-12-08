//! All robot-token lookups agree (migration `0125_live_robot`): the data
//! plane's `Tokens::find_for_project`, management's
//! `AccessCatalog::find_principal_by_token_digest`, and
//! `Robots::find_active_by_digest` all read robots through
//! `liberty_sql.live_robot`, so expired, deleted, rotated, foreign-project,
//! org-only, and live robot tokens get consistent answers. Human review: auth.

use liberty_core::{ProjectId, RobotId, Timestamp};
use liberty_store::{
    DEFAULT_ORGANIZATION, NewProject, NewRobot, PresentedPrincipal, ResolvedPrincipal,
    RobotResourceKind, Store,
};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use time::{Duration, OffsetDateTime};

use crate::fixture;

fn at(secs: i64) -> Timestamp {
    Timestamp::try_from(OffsetDateTime::now_utc() + Duration::seconds(secs)).unwrap()
}

/// What each robot-token lookup answers for one digest: the data plane on
/// `p1` and `p2`, management's principal lookup, and `Robots::find_active_by_digest`.
#[derive(Debug, PartialEq, Eq)]
struct Answers {
    data_p1: bool,
    data_p2: bool,
    management: Option<PresentedPrincipal>,
    active_robot: Option<RobotId>,
}

async fn answers(store: &Store, digest: &[u8; 32], now: Timestamp) -> Answers {
    let (p1, p2): (ProjectId, ProjectId) = ("p1".parse().unwrap(), "p2".parse().unwrap());
    let tokens = store.catalog().tokens();
    let data = async |project: &ProjectId| {
        tokens
            .find_for_project(digest, project, now)
            .await
            .unwrap()
            .is_some()
    };
    Answers {
        data_p1: data(&p1).await,
        data_p2: data(&p2).await,
        management: store
            .access()
            .find_principal_by_token_digest(digest, now)
            .await
            .unwrap(),
        active_robot: store
            .access()
            .robots()
            .find_active_by_digest(digest, now)
            .await
            .unwrap()
            .map(|r| r.id),
    }
}

async fn create_robot(
    store: &Store,
    id: &str,
    digest: &[u8; 32],
    expires_at: Option<Timestamp>,
    managed_by: (RobotResourceKind, &str),
) -> RobotId {
    let robot: RobotId = id.parse().unwrap();
    store
        .access()
        .robots()
        .create(NewRobot {
            id: &robot,
            label: id,
            token_sha256: digest,
            created_by: "admin",
            expires_at,
            managed_by_kind: managed_by.0,
            managed_by_id: managed_by.1,
        })
        .await
        .unwrap();
    robot
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn all_robot_lookups_agree_on_live_expired_deleted_rotated_and_scoped_tokens(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = fixture::store(pool, &connect);
    for project in ["p1", "p2"] {
        let new = NewProject::in_default_organization(project.parse().unwrap(), project);
        store.catalog().upsert_project(&new).await.unwrap();
    }

    let now = at(0);
    let expiry = at(3600);
    let (never_exp_d, expiring_d, deleted_d, rotated_old_d, rotated_new_d, org_only_d) = (
        [1_u8; 32], [2_u8; 32], [3_u8; 32], [4_u8; 32], [5_u8; 32], [6_u8; 32],
    );

    let never_exp = create_robot(
        &store,
        "rob-live",
        &never_exp_d,
        None,
        (RobotResourceKind::Project, "p1"),
    )
    .await;
    store
        .access()
        .robot_memberships()
        .upsert(&never_exp, RobotResourceKind::Project, "p1", &["editor"])
        .await
        .unwrap();

    let expiring = create_robot(
        &store,
        "rob-exp",
        &expiring_d,
        Some(expiry),
        (RobotResourceKind::Project, "p1"),
    )
    .await;
    store
        .access()
        .robot_memberships()
        .upsert(&expiring, RobotResourceKind::Project, "p1", &["editor"])
        .await
        .unwrap();

    let deleted = create_robot(
        &store,
        "rob-del",
        &deleted_d,
        None,
        (RobotResourceKind::Project, "p1"),
    )
    .await;
    store
        .access()
        .robot_memberships()
        .upsert(&deleted, RobotResourceKind::Project, "p1", &["editor"])
        .await
        .unwrap();
    assert!(store.access().robots().delete(&deleted).await.unwrap());

    let rotated = create_robot(
        &store,
        "rob-rot",
        &rotated_old_d,
        None,
        (RobotResourceKind::Project, "p1"),
    )
    .await;
    store
        .access()
        .robot_memberships()
        .upsert(&rotated, RobotResourceKind::Project, "p1", &["editor"])
        .await
        .unwrap();
    assert!(
        store
            .access()
            .robots()
            .rotate_digest(&rotated, &rotated_new_d)
            .await
            .unwrap()
    );

    let org_only = create_robot(
        &store,
        "rob-org",
        &org_only_d,
        None,
        (
            RobotResourceKind::Organization,
            DEFAULT_ORGANIZATION.as_str(),
        ),
    )
    .await;
    store
        .access()
        .robot_memberships()
        .upsert(
            &org_only,
            RobotResourceKind::Organization,
            DEFAULT_ORGANIZATION.as_str(),
            &["administrator"],
        )
        .await
        .unwrap();

    let presented = |robot: &RobotId| PresentedPrincipal {
        principal: ResolvedPrincipal::Robot(robot.clone()),
        bound_project: None,
    };
    let refused = || Answers {
        data_p1: false,
        data_p2: false,
        management: None,
        active_robot: None,
    };

    let cases = [
        (
            "live never-expiring robot in p1 (foreign on p2)",
            never_exp_d,
            now,
            Answers {
                data_p1: true,
                data_p2: false,
                management: Some(presented(&never_exp)),
                active_robot: Some(never_exp.clone()),
            },
        ),
        (
            "live expiring robot before expiry",
            expiring_d,
            now,
            Answers {
                data_p1: true,
                data_p2: false,
                management: Some(presented(&expiring)),
                active_robot: Some(expiring.clone()),
            },
        ),
        (
            "expiring robot at exact expiry instant (exclusive)",
            expiring_d,
            expiry,
            refused(),
        ),
        (
            "expired robot after expiry",
            expiring_d,
            at(7200),
            refused(),
        ),
        ("deleted / revoked robot", deleted_d, now, refused()),
        ("rotated old digest", rotated_old_d, now, refused()),
        (
            "rotated new digest",
            rotated_new_d,
            now,
            Answers {
                data_p1: true,
                data_p2: false,
                management: Some(presented(&rotated)),
                active_robot: Some(rotated.clone()),
            },
        ),
        (
            "org-only robot (no direct project role)",
            org_only_d,
            now,
            Answers {
                data_p1: false,
                data_p2: false,
                management: Some(presented(&org_only)),
                active_robot: Some(org_only.clone()),
            },
        ),
        ("unknown digest", [9_u8; 32], now, refused()),
    ];

    for (case, digest, check_at, expected) in cases {
        assert_eq!(answers(&store, &digest, check_at).await, expected, "{case}");
    }
}
