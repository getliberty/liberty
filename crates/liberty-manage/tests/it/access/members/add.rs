//! `member.add`: the local operator's add-or-set, behind `liberty member
//! add`. Only the operator runs it, only on the `liberty` CLI.

use liberty_manage::{Error, Missing, members};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::{SEEDED, applied, change_of, lake, last_administrator, stored};
use crate::fake::{MCP, add_user, http, mcp, operator, refused, robot};

fn add(user: &str, role: &str) -> members::Add {
    members::Add {
        project: "p1".parse().unwrap(),
        user: user.parse().unwrap(),
        role: role.to_owned(),
    }
}

#[sqlx::test(migrations = false)]
async fn member_add_joins_an_account_or_changes_a_members_role_with_audit(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    add_user(&lake, "dee", "dee@example.test").await;
    let service = lake.service();
    let ops = operator();
    let joined = applied(&service, &ops, add("dee", "contributor"), None).await;
    assert_eq!(joined.unwrap().role_name, "contributor");
    let created: serde_json::Value =
        serde_json::from_str(&change_of(&lake, "member.add").await).unwrap();
    assert_eq!(
        created,
        serde_json::json!({"after": {"user": "dee", "role": "contributor"}})
    );
    applied(&service, &ops, add("bob", "developer"), None)
        .await
        .unwrap();
    assert_eq!(
        stored(&lake, "p1").await,
        [
            "ann administrator",
            "bob developer",
            "cat viewer",
            "dee contributor"
        ]
    );
    let log = lake.log().await;
    let rows: Vec<_> = log
        .committed
        .iter()
        .map(|row| {
            (
                row.actor_kind.as_str(),
                row.front_end.as_str(),
                row.target.as_str(),
            )
        })
        .collect();
    assert_eq!(
        rows,
        [
            ("local_operator", "cli", "dee"),
            ("local_operator", "cli", "bob")
        ]
    );
}

#[sqlx::test(migrations = false)]
async fn member_add_refuses_unknown_accounts_roles_and_the_last_administrator(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let ops = operator();
    let stranger = applied(&service, &ops, add("nobody", "viewer"), None).await;
    refused(stranger, |error| {
        matches!(error, Error::NotFound(Missing::User))
    });
    let role = applied(&service, &ops, add("bob", "translator"), None).await;
    refused(role, |error| {
        matches!(error, Error::NotFound(Missing::Role))
    });
    let demoted = applied(&service, &ops, add("ann", "viewer"), None).await;
    refused(demoted, last_administrator);
    assert_eq!(stored(&lake, "p1").await, SEEDED);
}

#[sqlx::test(migrations = false)]
async fn member_add_is_the_local_operators_alone(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let admin = mcp(&robot("admin"));
    let offered = applied(&service, &admin, add("bob", "viewer"), None).await;
    refused(
        offered,
        |error| matches!(error, Error::NotOffered { channel, .. } if *channel == MCP),
    );
    let over_http = applied(&service, &http(&robot("admin")), add("bob", "viewer"), None).await;
    refused(over_http, |error| matches!(error, Error::NotOffered { .. }));
    assert_eq!(stored(&lake, "p1").await, SEEDED);
}
