//! `org_member.add`: the local operator's way to give a person an
//! organization role (`liberty org add`); never over MCP or HTTP.

use liberty_manage::{Error, Missing, org_members};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::{SEEDED, admin, applied, change_of, lake, last_administrator, stored};
use crate::fake::{mcp, operator, refused};

fn add(user: &str, role: &str) -> org_members::Add {
    org_members::Add {
        organization: "acme".parse().unwrap(),
        user: user.parse().unwrap(),
        role: role.to_owned(),
    }
}

#[sqlx::test(migrations = false)]
async fn org_add_joins_an_account_and_changes_a_member(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    applied(&service, &operator(), add("cat", "administrator"), None)
        .await
        .unwrap();
    assert_eq!(
        change_of(&lake, "org_member.add").await,
        serde_json::json!({"after": {"user": "cat", "role": "administrator"}})
    );
    applied(&service, &operator(), add("bob", "administrator"), None)
        .await
        .unwrap();
    assert_eq!(
        stored(&lake, "acme").await,
        [
            "ann administrator",
            "bob administrator",
            "cat administrator"
        ]
    );
    let log = lake.log().await;
    assert!(
        log.committed
            .iter()
            .all(|row| row.actor_kind == "local_operator" && row.front_end == "cli"),
        "{log:?}"
    );
}

#[sqlx::test(migrations = false)]
async fn org_add_refuses_a_missing_account_or_organization(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let nobody = applied(&service, &operator(), add("nobody", "member"), None).await;
    refused(nobody, |error| {
        matches!(error, Error::NotFound(Missing::User))
    });
    let elsewhere = org_members::Add {
        organization: "nowhere".parse().unwrap(),
        ..add("cat", "member")
    };
    let missing = applied(&service, &operator(), elsewhere, None).await;
    refused(missing, |error| {
        matches!(error, Error::NotFound(Missing::Target(_)))
    });
    assert_eq!(stored(&lake, "acme").await, SEEDED);
}

#[sqlx::test(migrations = false)]
async fn org_add_keeps_the_last_administrator(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let demoted = applied(&service, &operator(), add("ann", "member"), None).await;
    refused(demoted, last_administrator);
    assert_eq!(stored(&lake, "acme").await, SEEDED);
}

#[sqlx::test(migrations = false)]
async fn org_add_is_the_local_operators_only(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let over_mcp = applied(&service, &mcp(&admin()), add("cat", "member"), None).await;
    refused(over_mcp, |error| matches!(error, Error::NotOffered { .. }));
    assert_eq!(stored(&lake, "acme").await, SEEDED);
}
