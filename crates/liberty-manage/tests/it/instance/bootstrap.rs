//! `admin.bootstrap`: a fresh install's first instance and organization
//! administrator; idempotent for that account and organization, refused
//! once another administers the instance or for another organization, the
//! local operator's only.

use liberty_manage::instance::{AdminBootstrap, Bootstrapped};
use liberty_manage::{Conflict, Error, Missing, Mode, Outcome, TargetLevel};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::fake::{Lake, add_user, applied, mcp, operator, refused, robot};

fn bootstrap(user: &str) -> AdminBootstrap {
    AdminBootstrap {
        user: user.parse().unwrap(),
        organization: Some("acme".parse().unwrap()),
    }
}

/// `user`'s standing: whether it administers the instance, and its role in
/// `acme`.
async fn standing(lake: &Lake, user: &str) -> (bool, Option<String>) {
    sqlx::query_as(
        "SELECT EXISTS (SELECT 1 FROM instance_admins
                        WHERE principal_kind = 'user' AND principal_id = $1),
                (SELECT role_name FROM organization_memberships
                 WHERE organization_id = 'acme' AND user_id = $1)",
    )
    .bind(user)
    .fetch_one(lake.pool())
    .await
    .unwrap()
}

async fn lake(pool: PgPoolOptions, connect: PgConnectOptions) -> Lake {
    let lake = Lake::new(pool, connect, &[]).await;
    for id in ["ann", "bob"] {
        add_user(&lake, id, &format!("{id}@example.test")).await;
    }
    lake
}

#[sqlx::test(migrations = false)]
async fn bootstrap_makes_the_first_administrator_once_and_audits_it(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let done = applied(&service, &operator(), bootstrap("ann"), None).await;
    assert_eq!(
        done.unwrap(),
        Bootstrapped {
            user_id: "ann".parse().unwrap(),
            organization_id: "acme".parse().unwrap(),
            changed: true,
        }
    );
    assert_eq!(
        standing(&lake, "ann").await,
        (true, Some("administrator".to_owned()))
    );
    // Again: nothing changes, and it still succeeds.
    let again = applied(&service, &operator(), bootstrap("ann"), None).await;
    assert!(!again.unwrap().changed);
    let log = lake.log().await;
    let rows: Vec<_> = log
        .committed
        .iter()
        .filter(|row| row.command == "admin.bootstrap")
        .collect();
    assert_eq!(rows.len(), 2, "each run is audited: {log:?}");
    let first: serde_json::Value =
        serde_json::from_str(rows[0].change.as_deref().unwrap()).unwrap();
    assert_eq!(
        first,
        serde_json::json!({
            "before": {"instanceAdmin": false, "organization": "acme"},
            "after": {"instanceAdmin": true, "organization": "acme",
                      "organizationRole": "administrator"},
        })
    );
    assert_eq!(rows[0].target, "ann");
    assert_eq!(rows[0].actor_kind, "local_operator");
}

#[sqlx::test(migrations = false)]
async fn bootstrap_is_refused_once_another_administers_the_instance(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    applied(&service, &operator(), bootstrap("ann"), None)
        .await
        .unwrap();
    let second = applied(&service, &operator(), bootstrap("bob"), None).await;
    refused(second, |error| {
        matches!(error, Error::Conflict(Conflict::InstanceBootstrapped))
    });
    assert_eq!(standing(&lake, "bob").await, (false, None));
}

#[sqlx::test(migrations = false)]
async fn bootstrap_raises_an_existing_member_and_refuses_a_missing_target(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    sqlx::query(
        "INSERT INTO organization_memberships (organization_id, user_id, role_name)
         VALUES ('acme', 'ann', 'member')",
    )
    .execute(lake.pool())
    .await
    .unwrap();
    let service = lake.service();
    let nobody = applied(&service, &operator(), bootstrap("nobody"), None).await;
    refused(nobody, |error| {
        matches!(error, Error::NotFound(Missing::ActiveUser))
    });
    let elsewhere = AdminBootstrap {
        organization: Some("nowhere".parse().unwrap()),
        ..bootstrap("ann")
    };
    let missing = applied(&service, &operator(), elsewhere, None).await;
    refused(missing, |error| {
        matches!(
            error,
            Error::NotFound(Missing::Target(TargetLevel::Organization))
        )
    });
    assert_eq!(
        standing(&lake, "ann").await,
        (false, Some("member".to_owned()))
    );
    applied(&service, &operator(), bootstrap("ann"), None)
        .await
        .unwrap();
    assert_eq!(
        standing(&lake, "ann").await,
        (true, Some("administrator".to_owned()))
    );
}

#[sqlx::test(migrations = false)]
async fn bootstrap_of_a_disabled_account_is_refused(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    sqlx::query("UPDATE users SET disabled_at = now() WHERE user_id = 'ann'")
        .execute(lake.pool())
        .await
        .unwrap();
    let service = lake.service();
    let disabled = applied(&service, &operator(), bootstrap("ann"), None).await;
    refused(disabled, |error| {
        matches!(error, Error::NotFound(Missing::ActiveUser))
    });
    assert_eq!(standing(&lake, "ann").await, (false, None));
}

#[sqlx::test(migrations = false)]
async fn bootstrap_dry_run_changes_nothing_and_mcp_is_refused(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let planned = service
        .run(&operator(), bootstrap("ann"), Mode::DryRun, None)
        .await
        .unwrap();
    assert!(matches!(planned, Outcome::WouldApply(_)), "{planned:?}");
    let over_mcp = applied(&service, &mcp(&robot("ops")), bootstrap("ann"), None).await;
    refused(over_mcp, |error| matches!(error, Error::NotOffered { .. }));
    assert_eq!(standing(&lake, "ann").await, (false, None));
    assert_eq!(lake.log().await.committed, []);
}

#[sqlx::test(migrations = false)]
async fn bootstrap_rolls_back_with_its_audit_row(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = lake(pool, connect).await;
    lake.fail_on("INSERT", "organization_memberships").await;
    let service = lake.service();
    let failed = applied(&service, &operator(), bootstrap("ann"), None).await;
    assert!(failed.is_err(), "{failed:?}");
    assert_eq!(
        standing(&lake, "ann").await,
        (false, None),
        "no half bootstrap"
    );
    assert_eq!(lake.log().await.committed, []);
}

#[sqlx::test(migrations = false)]
async fn concurrent_bootstraps_make_exactly_one_administrator(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    // Two services: two pools, so the calls really run at once.
    let (one, two) = (lake.service(), lake.service());
    let (ops_one, ops_two) = (operator(), operator());
    let (ann, bob) = tokio::join!(
        applied(&one, &ops_one, bootstrap("ann"), None),
        applied(&two, &ops_two, bootstrap("bob"), None),
    );
    let outcomes = [ann.map(drop), bob.map(drop)];
    let refusals: Vec<_> = outcomes.iter().filter_map(|o| o.as_ref().err()).collect();
    assert_eq!(refusals.len(), 1, "exactly one bootstraps: {outcomes:?}");
    assert!(
        matches!(refusals[0], Error::Conflict(Conflict::InstanceBootstrapped)),
        "{outcomes:?}"
    );
    let admins: i64 = sqlx::query_scalar("SELECT count(*) FROM instance_admins")
        .fetch_one(lake.pool())
        .await
        .unwrap();
    assert_eq!(admins, 1);
}

/// Bootstrapping is once: an instance administrator gets another
/// organization explicitly (`liberty org add`), never by bootstrapping
/// again (decision `2026-12-18-authorization-fixes`).
#[sqlx::test(migrations = false)]
async fn bootstrap_of_an_administrator_into_another_organization_is_refused(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    applied(&service, &operator(), bootstrap("ann"), None)
        .await
        .unwrap();
    let elsewhere = AdminBootstrap {
        organization: Some("rival".parse().unwrap()),
        ..bootstrap("ann")
    };
    let refusal = applied(&service, &operator(), elsewhere, None).await;
    refused(refusal, |error| {
        matches!(error, Error::Conflict(Conflict::InstanceBootstrapped))
    });
    let in_rival: Option<String> = sqlx::query_scalar(
        "SELECT role_name FROM organization_memberships
         WHERE organization_id = 'rival' AND user_id = 'ann'",
    )
    .fetch_optional(lake.pool())
    .await
    .unwrap();
    assert_eq!(in_rival, None);
    let again = applied(&service, &operator(), bootstrap("ann"), None).await;
    assert!(
        !again.unwrap().changed,
        "the same organization stays idempotent"
    );
}
