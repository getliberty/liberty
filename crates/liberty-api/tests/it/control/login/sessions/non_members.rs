//! A non-member signs in on a project host (owner decisions
//! `2026-12-18-owner-decisions-resolved` F6; human review: auth): password
//! login admits any active account, and the session holds no role in the
//! project. `/users/me` answers no roles, so Studio shows its
//! request-access screen; the session is a stranger to the project, which
//! serves its reads exactly as an anonymous caller's (decision
//! `2026-12-18-session-admission-fix`) and refuses its writes and
//! administration 403.

use http::StatusCode;
use liberty_core::AuthLimits;
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::super::super::auth::header;
use super::super::super::session::{HOST, OTHER_HOST};
use super::super::harness::{
    ALICE_EMAIL, ALICE_ID, ALICE_PASSWORD, BOB_EMAIL, BOB_ID, BOB_PASSWORD, LoginFixture, form_body,
};

/// The CLI's loopback callback: allowed on every project host.
const CALLBACK: &str = "http://localhost:4321/callback";

/// Signs `email` in on `host` as the CLI does (`type=token`) and trades the
/// sid for the session token.
async fn login_on(fx: &LoginFixture, host: &str, email: &str, password: &str) -> String {
    let body = form_body(&[
        ("email", email),
        ("password", password),
        ("origin", CALLBACK),
        ("type", "token"),
    ]);
    let form = [("content-type", "application/x-www-form-urlencoded")];
    let path = "/v2026-11-24/auth/login/password";
    let response = fx.server.send("POST", host, path, &form, &body).await;
    assert_eq!(
        response.status,
        StatusCode::SEE_OTHER,
        "{:?}",
        response.body
    );
    let location = header(&response, "location").expect("Location");
    let encoded = location
        .strip_prefix(&format!("{CALLBACK}?url="))
        .expect("the CLI callback");
    let url = percent_encoding::percent_decode_str(encoded)
        .decode_utf8()
        .unwrap();
    let (_, sid) = url.split_once("sid=").expect("a sid");
    let fetch = format!("/v2026-11-24/auth/fetch?sid={sid}");
    let fetched = fx.server.get(host, &fetch).await;
    assert_eq!(fetched.status, StatusCode::OK, "{:?}", fetched.body);
    format!("Bearer {}", fetched.json()["token"].as_str().unwrap())
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn a_non_member_signs_in_with_no_role_and_reads_as_anonymous(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let fx = LoginFixture::start(pool, connect, AuthLimits::DEFAULT).await;
    fx.create_user(ALICE_ID, ALICE_EMAIL, "Alice", ALICE_PASSWORD)
        .await;
    fx.create_user(BOB_ID, BOB_EMAIL, "Bob", BOB_PASSWORD).await;
    fx.add_member("p1", ALICE_ID, "editor").await;
    fx.add_member("p2", BOB_ID, "editor").await;
    let mutate = "/v2025-02-19/data/mutate/d1?visibility=sync";
    let create = json!({"mutations": [
        {"create": {"_id": "doc1", "_type": "post"}},
        {"create": {"_id": "drafts.doc2", "_type": "post"}},
    ]})
    .to_string();
    let bob = login_on(&fx, OTHER_HOST, BOB_EMAIL, BOB_PASSWORD).await;
    let json = ("content-type", "application/json");
    let made = fx
        .server
        .send(
            "POST",
            OTHER_HOST,
            mutate,
            &[("authorization", &bob), json],
            &create,
        )
        .await;
    assert_eq!(made.status, StatusCode::OK, "{:?}", made.body);

    let alice = login_on(&fx, OTHER_HOST, ALICE_EMAIL, ALICE_PASSWORD).await;
    let get = async |host: &str, path: &str| {
        let response = fx
            .server
            .request("GET", host, path, &[("authorization", &alice)])
            .await;
        (response.status, response.json())
    };
    let (status, me) = get(OTHER_HOST, "/v2025-02-19/users/me").await;
    assert_eq!(status, StatusCode::OK, "{me}");
    assert_eq!(
        (me["id"].as_str(), &me["roles"]),
        (Some(ALICE_ID), &json!([]))
    );
    // The public dataset: its published documents, as anonymous reads them.
    for (path, field) in [
        ("/v2025-02-19/data/query/d1?query=*", "result"),
        ("/v2025-02-19/data/doc/d1/doc1,drafts.doc2", "documents"),
    ] {
        let anonymous = fx.server.request("GET", OTHER_HOST, path, &[]).await;
        let (status, found) = get(OTHER_HOST, path).await;
        assert_eq!(status, StatusCode::OK, "{found}");
        assert_eq!(found[field], anonymous.json()[field], "{path}");
        assert_eq!(found[field].as_array().map(Vec::len), Some(1), "{found}");
    }
    for path in ["/v2025-02-19/apis/graphql", "/v2025-02-19/users/u-bob"] {
        let (status, refused) = get(OTHER_HOST, path).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{path}: {refused}");
    }
    let delete = json!({"mutations": [{"delete": {"id": "doc1"}}]}).to_string();
    let refused = fx
        .server
        .send(
            "POST",
            OTHER_HOST,
            mutate,
            &[("authorization", &alice), json],
            &delete,
        )
        .await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN, "{:?}", refused.body);

    // The same session keeps its role where its user is a member.
    let (status, me) = get(HOST, "/v2025-02-19/users/me").await;
    assert_eq!((status, &me["role"]), (StatusCode::OK, &json!("editor")));
}

/// `GET /projects/<id>` answers by the one membership rule, on the project
/// host and on the global host: `SIO-404-PNF` for a project that does not
/// exist (whoever asks: Studio reads it before anyone signs in), then 401
/// to an anonymous caller, then 403 to a stranger. A document action of a
/// stranger is refused 403, as a mutation is.
#[sqlx::test(migrator = "crate::MIGRATOR")]
async fn a_stranger_is_refused_the_project_403_after_its_lookup(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let fx = LoginFixture::start(pool, connect, AuthLimits::DEFAULT).await;
    fx.create_user(ALICE_ID, ALICE_EMAIL, "Alice", ALICE_PASSWORD)
        .await;
    fx.create_user(BOB_ID, BOB_EMAIL, "Bob", BOB_PASSWORD).await;
    fx.add_member("p1", ALICE_ID, "editor").await;
    fx.add_member("p2", BOB_ID, "editor").await;
    let alice = login_on(&fx, HOST, ALICE_EMAIL, ALICE_PASSWORD).await;
    let bob = login_on(&fx, OTHER_HOST, BOB_EMAIL, BOB_PASSWORD).await;
    let status = async |host: &str, path: &str, bearer: Option<&str>| {
        let headers: Vec<(&str, &str)> = bearer.map(|b| ("authorization", b)).into_iter().collect();
        let answer = fx.server.request("GET", host, path, &headers).await;
        (answer.status, answer.json()["errorCode"].clone())
    };
    let missing = "/v2025-02-19/projects/nowhere";
    for bearer in [None, Some(alice.as_str())] {
        assert_eq!(
            status("localhost", missing, bearer).await,
            (StatusCode::NOT_FOUND, json!("SIO-404-PNF"))
        );
    }
    for host in [OTHER_HOST, "localhost"] {
        let path = "/v2025-02-19/projects/p2";
        let (anonymous, _) = status(host, path, None).await;
        assert_eq!(anonymous, StatusCode::UNAUTHORIZED, "{host}");
        let (stranger, _) = status(host, path, Some(&alice)).await;
        assert_eq!(stranger, StatusCode::FORBIDDEN, "{host}");
        let (member, _) = status(host, path, Some(&bob)).await;
        assert_eq!(member, StatusCode::OK, "{host}");
    }

    let edit = json!({"actions": [{
        "actionType": "sanity.action.document.edit",
        "draftId": "drafts.doc1",
        "publishedId": "doc1",
        "patch": {"set": {"title": "x"}},
    }]});
    let refused = fx
        .server
        .send(
            "POST",
            OTHER_HOST,
            "/v2025-02-19/data/actions/d1",
            &[
                ("authorization", &alice),
                ("content-type", "application/json"),
            ],
            &edit.to_string(),
        )
        .await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN, "{:?}", refused.body);
}
