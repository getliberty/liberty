//! Organization members from the console (`org_member.*`), the signed-in
//! caller's own standing (`principal.me`) and dataset descriptions in the
//! list: a role change plans then applies, a removal waits for the typed
//! id and goes stale when the member is removed and added again, the last
//! administrator is a 409 conflict, and an organization the operator holds
//! no role in is an empty 404.
//! Human review: privilege (organization roles), confirmation.

use http::StatusCode;
use liberty_store::NewUser;
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::harness::Console;

/// The organization every test project belongs to.
const ORG: &str = "default";

/// Makes account `user` with organization `role` in [`ORG`].
async fn join(console: &Console, user: &str, role: &str) {
    let account = NewUser {
        id: &user.parse().unwrap(),
        email: &format!("{user}@example.test"),
        name: user,
        password_hash: None,
    };
    let users = console.store.access().users();
    if users
        .find_by_id(&user.parse().unwrap())
        .await
        .unwrap()
        .is_none()
    {
        users.create(account).await.unwrap();
    }
    sqlx::query(
        "INSERT INTO organization_memberships (organization_id, user_id, role_name)
         VALUES ($1, $2, $3)",
    )
    .bind(ORG)
    .bind(user)
    .bind(role)
    .execute(&console.raw)
    .await
    .unwrap();
}

/// The members of [`ORG`], as `<user> <role>`.
async fn stored(console: &Console) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT user_id || ' ' || role_name FROM organization_memberships
         WHERE organization_id = $1 ORDER BY user_id",
    )
    .bind(ORG)
    .fetch_all(&console.raw)
    .await
    .unwrap()
}

fn member(user: &str, role: Option<&str>) -> Value {
    match role {
        Some(role) => json!({"input": {"organization": ORG, "user": user, "role": role}}),
        None => json!({"input": {"organization": ORG, "user": user}}),
    }
}

/// A signed-in operator who administers [`ORG`], where `u-m` is a member.
async fn administering(pool: PgPoolOptions, connect: &PgConnectOptions) -> Console {
    let console = Console::signed_in(pool, connect, "administrator").await;
    join(&console, "operator", "administrator").await;
    join(&console, "u-m", "member").await;
    console
}

#[sqlx::test(migrations = false)]
async fn console_org_members_list_then_change_a_role_after_a_plan(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let console = administering(pool, &connect).await;
    let listed = console
        .command("org_member.list", &json!({"organization": ORG}))
        .await;
    assert_eq!(listed.status, StatusCode::OK, "{}", listed.body);
    assert_eq!(
        listed.body["result"],
        json!([
            {"userId": "operator", "roleName": "administrator", "name": "operator", "email": "operator@example.com"},
            {"userId": "u-m", "roleName": "member", "name": "u-m", "email": "u-m@example.test"},
        ])
    );
    let mut body = member("u-m", Some("administrator"));
    body["dryRun"] = json!(true);
    let planned = console.command("org_member.set_role", &body).await;
    assert_eq!(planned.status, StatusCode::OK, "{}", planned.body);
    assert_eq!(planned.body["plan"]["command"], "org_member.set_role");
    assert_eq!(
        planned.body["plan"]["change"]["after"]["role"],
        "administrator"
    );
    assert_eq!(
        stored(&console).await,
        ["operator administrator", "u-m member"],
        "a plan changes nothing"
    );
    body["dryRun"] = json!(false);
    let changed = console.command("org_member.set_role", &body).await;
    assert_eq!(changed.status, StatusCode::OK, "{}", changed.body);
    assert_eq!(
        changed.body["result"],
        json!({"userId": "u-m", "roleName": "administrator"})
    );
}

#[sqlx::test(migrations = false)]
async fn console_org_member_remove_runs_after_the_typed_id_and_goes_stale(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let console = administering(pool, &connect).await;
    let answer = console
        .answer_for("org_member.remove", &member("u-m", None), ("u-m", ORG))
        .await;
    // Removed and added again between question and answer: another row.
    sqlx::query("DELETE FROM organization_memberships WHERE user_id = 'u-m'")
        .execute(&console.raw)
        .await
        .unwrap();
    join(&console, "u-m", "member").await;
    let mut stale = member("u-m", None);
    stale["confirm"] = answer;
    let refused = console.command("org_member.remove", &stale).await;
    assert_eq!(refused.status, StatusCode::CONFLICT, "{}", refused.body);
    assert_eq!(refused.body["code"], "confirmationStale");

    let answer = console
        .answer_for("org_member.remove", &member("u-m", None), ("u-m", ORG))
        .await;
    let mut confirmed = member("u-m", None);
    confirmed["confirm"] = answer;
    let removed = console.command("org_member.remove", &confirmed).await;
    assert_eq!(removed.status, StatusCode::OK, "{}", removed.body);
    assert_eq!(stored(&console).await, ["operator administrator"]);
}

#[sqlx::test(migrations = false)]
async fn console_org_member_changes_keep_the_last_administrator_and_tenancy(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let console = administering(pool, &connect).await;
    let own = console
        .command("org_member.set_role", &member("operator", Some("member")))
        .await;
    assert_eq!(own.status, StatusCode::CONFLICT, "{}", own.body);
    assert_eq!(own.body["code"], "conflict");
    let message = own.body["message"].as_str().unwrap();
    assert!(message.contains("last administrator"), "{message}");
    let foreign = console
        .command(
            "org_member.set_role",
            &json!({"input": {"organization": "elsewhere", "user": "u-m", "role": "member"}}),
        )
        .await;
    assert_eq!(foreign.status, StatusCode::NOT_FOUND, "{}", foreign.body);
    assert_eq!(foreign.body, Value::Null, "an empty 404");
    // The local operator's upsert is never offered to the console.
    let add = console
        .command("org_member.add", &member("u-m", Some("administrator")))
        .await;
    assert_eq!(add.status, StatusCode::NOT_FOUND, "{}", add.body);
    assert_eq!(
        stored(&console).await,
        ["operator administrator", "u-m member"]
    );
}

#[sqlx::test(migrations = false)]
async fn console_org_members_need_an_organization_role(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    // Instance administration lets the operator see the organization; it
    // grants no organization role.
    let console = Console::signed_in(pool, &connect, "administrator").await;
    join(&console, "u-m", "member").await;
    let listed = console
        .command("org_member.list", &json!({"organization": ORG}))
        .await;
    assert_eq!(listed.status, StatusCode::NOT_FOUND, "{}", listed.body);
    let changed = console
        .command("org_member.set_role", &member("u-m", Some("administrator")))
        .await;
    assert_eq!(changed.status, StatusCode::NOT_FOUND, "{}", changed.body);
    assert_eq!(stored(&console).await, ["u-m member"]);
}

#[sqlx::test(migrations = false)]
async fn console_me_answers_the_operators_roles_and_ceiling(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let console = Console::signed_in(pool, &connect, "editor").await;
    join(&console, "operator", "administrator").await;
    let mut me = console.command("principal.me", &json!({})).await;
    assert_eq!(me.status, StatusCode::OK, "{}", me.body);
    let reqs = me.body["result"]["readRequirements"].take();
    assert!(
        reqs.as_array().unwrap().contains(
            &json!({"command": "cors.list", "needs": {"level": "project", "role": "developer"}})
        ),
        "{reqs}"
    );
    let write_reqs = me.body["result"]["writeRequirements"].take();
    assert!(
        write_reqs.as_array().unwrap().contains(
            &json!({"command": "project.delete", "needs": {"level": "project", "role": "administrator"}})
        ),
        "{write_reqs}"
    );
    let org_project_writes = json!([
        "member.set_role",
        "member.remove",
        "invite.create",
        "invite.reissue",
        "invite.revoke",
        "access_request.approve",
        "access_request.decline"
    ]);
    assert_eq!(
        me.body["result"],
        json!({
            "kind": "user",
            "id": "operator",
            "instanceAdmin": true,
            "organizations": [{
                "organization": ORG,
                "roles": ["administrator"],
                "assignableRoles": ["administrator", "member"],
                "reads": ["org.get", "org_member.list"],
                "projectReads": ["project.get", "project.overview", "member.list", "invite.list", "access_request.list"],
                "writes": ["org.update", "org.delete", "org_member.set_role", "org_member.remove", "project.create"],
                "projectWrites": org_project_writes,
            }],
            // An editor reads datasets but no infrastructure; its org role
            // adds org-level project membership writes on p1.
            "projects": [{
                "project": "p1",
                "roles": ["editor"],
                "assignableRoles": ["editor", "contributor", "viewer"],
                "reads": ["groq.explain", "project.get", "project.overview", "dataset.list", "dataset.mirror.status", "role.list", "member.list", "invite.list", "access_request.list"],
                "writes": org_project_writes,
            }],
            "readRequirements": null,
            "writeRequirements": null,
        })
    );
    let unknown = console
        .command("principal.me", &json!({"who": "else"}))
        .await;
    assert_eq!(unknown.status, StatusCode::BAD_REQUEST, "{}", unknown.body);
}

#[sqlx::test(migrations = false)]
async fn console_dataset_list_shows_descriptions_to_their_editors(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let console = Console::signed_in(pool, &connect, "administrator").await;
    let edit = json!({"input": {"project": "p1", "dataset": "d1", "description": "QA"}});
    let edited = console.command("dataset.edit", &edit).await;
    assert_eq!(edited.status, StatusCode::OK, "{}", edited.body);
    let listed = console
        .command("dataset.list", &json!({"project": "p1"}))
        .await;
    assert_eq!(listed.status, StatusCode::OK, "{}", listed.body);
    assert_eq!(
        listed.body["result"],
        json!([{"name": "d1", "aclMode": "public", "description": "QA"}])
    );
    sqlx::query("UPDATE memberships SET role_name = 'viewer' WHERE user_id = 'operator'")
        .execute(&console.raw)
        .await
        .unwrap();
    let viewed = console
        .command("dataset.list", &json!({"project": "p1"}))
        .await;
    assert_eq!(
        viewed.body["result"],
        json!([{"name": "d1", "aclMode": "public"}]),
        "a viewer reads no description"
    );
}
