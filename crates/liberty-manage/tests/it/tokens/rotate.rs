//! `token.rotate`: a robot replaces its own token; the old digest is gone
//! and the new one answered once. A caller that is no robot is refused
//! (`NotAnApiToken`, 403), and a robot no project of its scope manages is
//! not found.

use liberty_manage::tokens::Rotate;
use liberty_manage::{Error, Missing, ProjectRole};
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::support::{applied, seeded, user};
use crate::fake::{Lake, http, operator, project_member, refused, robot};

async fn digest(lake: &Lake, id: &str) -> Vec<u8> {
    sqlx::query_scalar("SELECT token_sha256 FROM robots WHERE robot_id = $1")
        .bind(id)
        .fetch_one(lake.pool())
        .await
        .unwrap()
}

#[sqlx::test(migrations = false)]
async fn a_robot_rotates_only_its_own_token(pool: PgPoolOptions, connect: PgConnectOptions) {
    let members = [
        (robot("bot"), project_member("p1", &[ProjectRole::Viewer])),
        (
            user("u1"),
            project_member("p1", &[ProjectRole::Administrator]),
        ),
        (robot("ghost"), project_member("p1", &[ProjectRole::Viewer])),
    ];
    let lake = Lake::with_principals(pool, connect, &members).await;
    seeded(&lake, "bot", "p1", "viewer", 1).await;
    let service = lake.service();

    let rotated = applied(&service, &http(&robot("bot")), Rotate {}, None)
        .await
        .unwrap();
    assert_eq!(rotated.robot.id.as_str(), "bot");
    assert_eq!(rotated.robot.roles, ["viewer"], "roles stay");
    let token = rotated.token.expose().to_owned();
    assert_eq!(
        digest(&lake, "bot").await,
        liberty_auth::token_sha256(&token)
    );
    assert_ne!(
        digest(&lake, "bot").await,
        vec![1; 32],
        "the old digest is gone"
    );

    for caller in [http(&user("u1")), operator()] {
        let refusal = applied(&service, &caller, Rotate {}, None).await;
        refused(refusal, |error| matches!(error, Error::NotAnApiToken));
    }
    assert_eq!(Error::NotAnApiToken.http_status(), 403);
    let ghost = applied(&service, &http(&robot("ghost")), Rotate {}, None).await;
    refused(ghost, |error| {
        matches!(error, Error::NotFound(Missing::Robot))
    });

    let log = lake.log().await;
    let changes: Vec<_> = log
        .committed
        .iter()
        .map(|row| {
            let change = row.change.as_deref().unwrap();
            assert!(!change.contains(&token), "the audit never holds the token");
            (
                row.command.as_str(),
                serde_json::from_str::<serde_json::Value>(change).unwrap(),
            )
        })
        .collect();
    let named = json!({"id": "bot"});
    let replaced = json!({"id": "bot", "tokenReplaced": true});
    assert_eq!(
        changes,
        [("token.rotate", json!({"before": named, "after": replaced}))]
    );
}
