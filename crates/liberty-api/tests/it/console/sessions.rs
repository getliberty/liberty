//! Console admission and revocation as memberships change.
//! A revoked session or a disabled user, as the data plane sees it: once
//! the node revalidates (the server does every
//! `AuthLimits::access_revalidate`; here the test does it), the next
//! request of the session is refused and an open listener of it ends with
//! a `channelError` 401, with no clock moved past the session cache's time
//! to live. Other sessions keep their access and their listeners.
//! Human review: auth (session cache, revocation).

use http::StatusCode;
use liberty_auth::token_sha256;
use liberty_core::{AclMode, DatasetScope, UserId};
use liberty_testkit::TestStream;
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::harness::{Console, USER};
use super::members::{LISTEN, listen, next, server, write};
use crate::data::lake::{HOST, dataset_in};
use crate::grants_write::fixture::session_for;

/// The next event of `stream` that is not a mutation it was owed.
async fn after_mutations(stream: &mut TestStream) -> Option<(String, Value)> {
    loop {
        match next(stream).await {
            Some((name, _)) if name == "mutation" => {}
            other => return other,
        }
    }
}

/// `stream` ends with one `channelError` 401, then nothing.
async fn ends_refused(stream: &mut TestStream) {
    let (name, data) = after_mutations(stream).await.expect("a last event");
    assert_eq!(name, "channelError", "{data}");
    assert_eq!(data["statusCode"], 401, "{data}");
    assert_eq!(next(stream).await, None, "then the end");
}

#[sqlx::test(migrations = false)]
async fn a_disabled_user_and_a_revoked_session_lose_access_at_the_next_revalidation(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let console = Console::signed_in(pool, &connect, "administrator").await;
    let disabled = session_for(&console.store, "u-ed", "editor").await;
    let revoked = session_for(&console.store, "u-flo", "editor").await;
    let kept = session_for(&console.store, "u-gus", "editor").await;
    let (server, generations) = server(&console).await;
    for (token, id) in [(&disabled, "a1"), (&revoked, "a2"), (&kept, "a3")] {
        assert_eq!(write(&server, token, id).await, StatusCode::OK);
    }
    let mut disabled_listener = listen(&server, &disabled).await;
    let mut revoked_listener = listen(&server, &revoked).await;
    let mut kept_listener = listen(&server, &kept).await;

    let access = console.store.access();
    let ed: UserId = "u-ed".parse().unwrap();
    access.users().disable(&ed).await.unwrap();
    let digest = token_sha256(&revoked);
    assert!(access.sessions().revoke_by_digest(&digest).await.unwrap());
    // Until this node revalidates, the cached sessions answer (the bound)…
    assert_eq!(write(&server, &disabled, "b").await, StatusCode::OK);
    // …and the next request after it is refused.
    assert_eq!(generations.revalidate().await.unwrap().ended, 2);
    for (token, id) in [(&disabled, "c1"), (&revoked, "c2")] {
        assert_eq!(write(&server, token, id).await, StatusCode::UNAUTHORIZED);
    }
    assert_eq!(write(&server, &kept, "c").await, StatusCode::OK);
    ends_refused(&mut disabled_listener).await;
    ends_refused(&mut revoked_listener).await;
    // The other session's listener goes on and still hears its writes.
    loop {
        let (name, data) = next(&mut kept_listener).await.expect("the kept write");
        assert_eq!(name, "mutation", "{data}");
        if data["documentId"] == "drafts.c" {
            break;
        }
    }
    // Reconnecting is refused before a stream opens.
    let bearer = format!("Bearer {disabled}");
    let again = server
        .request("GET", HOST, LISTEN, &[("authorization", bearer.as_str())])
        .await;
    assert_eq!(again.status, StatusCode::UNAUTHORIZED);
}

/// Instance operations are hidden even from administrators of a tenant.
async fn instance_is_private(console: &Console) {
    let me = console.command("principal.me", &json!({})).await;
    assert_eq!(me.status, StatusCode::OK);
    assert_eq!(me.body["result"]["instanceAdmin"], false);
    for (name, input) in [
        ("audit.list", json!({})),
        ("instance.metrics", json!({})),
        (
            "instance.metrics_history",
            json!({"window": "month", "metric": "requests"}),
        ),
        ("org.create", json!({"input": {"name": "New organization"}})),
    ] {
        let reply = console.command(name, &input).await;
        assert_eq!(
            (reply.status, reply.body),
            (StatusCode::NOT_FOUND, Value::Null),
            "{name}"
        );
    }
}

async fn only_p1_is_visible(console: &Console) {
    let listed = console.command("project.list", &json!({})).await;
    assert_eq!(listed.status, StatusCode::OK);
    let projects = listed.body["result"].as_array().unwrap();
    assert_eq!(projects.len(), 1);
    assert_eq!(projects[0]["id"], "p1");
    let hidden = console
        .command("project.overview", &json!({"project": "p2"}))
        .await;
    assert_eq!(
        (hidden.status, hidden.body),
        (StatusCode::NOT_FOUND, Value::Null)
    );

    assert_eq!(
        console
            .command("dataset.list", &json!({"project": "p1"}))
            .await
            .status,
        StatusCode::OK
    );
}

#[sqlx::test(migrations = false)]
async fn console_project_members_see_only_their_projects_until_removed(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let mut console = Console::signed_out(pool, &connect, |service| service).await;
    let refused = console.attempt_login().await;
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);
    assert!(!refused.headers().contains_key("set-cookie"));

    let sibling = DatasetScope {
        project: "p2".parse().unwrap(),
        dataset: "d2".parse().unwrap(),
    };
    dataset_in(&console.store, &sibling, AclMode::Public).await;
    let (project, user) = ("p1".parse().unwrap(), USER.parse().unwrap());
    console
        .store
        .access()
        .memberships()
        .upsert(&project, &user, "viewer")
        .await
        .unwrap();
    console.login().await;
    only_p1_is_visible(&console).await;
    let memberships = console.store.access().memberships();
    let edit = json!({"input": {"project": "p1", "dataset": "d1", "description": "Reviewed"}});
    assert_eq!(
        console.command("dataset.edit", &edit).await.status,
        StatusCode::NOT_FOUND
    );
    memberships
        .upsert(&project, &user, "administrator")
        .await
        .unwrap();
    assert_eq!(
        console.command("dataset.edit", &edit).await.status,
        StatusCode::OK
    );
    instance_is_private(&console).await;
    assert!(memberships.remove(&project, &user).await.unwrap());
    assert_eq!(
        console.command("principal.me", &json!({})).await.status,
        StatusCode::FORBIDDEN
    );
}

#[sqlx::test(migrations = false)]
async fn console_organization_administration_grants_no_project_dataset_access(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let mut console = Console::signed_out(pool, &connect, |service| service).await;
    let (org, user) = ("default".parse().unwrap(), USER.parse().unwrap());
    console
        .store
        .access()
        .organization_memberships()
        .upsert(&org, &user, "administrator")
        .await
        .unwrap();
    console.login().await;
    instance_is_private(&console).await;
    let members = console
        .command("org_member.list", &json!({"organization": org}))
        .await;
    assert_eq!(members.status, StatusCode::OK);
    let denied = console
        .command("dataset.list", &json!({"project": "p1"}))
        .await;
    assert_eq!(
        (denied.status, denied.body),
        (StatusCode::NOT_FOUND, Value::Null)
    );
    assert!(
        console
            .store
            .access()
            .organization_memberships()
            .remove(&org, &user)
            .await
            .unwrap()
    );
    assert_eq!(
        console.command("principal.me", &json!({})).await.status,
        StatusCode::FORBIDDEN
    );
}
