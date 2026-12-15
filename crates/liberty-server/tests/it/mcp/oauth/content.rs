//! Signed grants bind one selected project to each connection. Compare
//! effective GROQ reads to the HTTP data plane. Human review: grants.

use std::net::SocketAddr;

use liberty_auth::SessionToken;
use liberty_store::Store;
use liberty_testkit::TestServer;
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use ureq::http::StatusCode;

use super::{
    CONTENT_SCOPE, HOST, SCOPE, USER, check_metadata, content_flags, grant_role, http_reader,
    identity, issuer, link_reader, list, post, prepare, restrict_to_posts, set_read_filter, start,
    tool, url_of,
};

fn check_project(addr: SocketAddr, token: &str, selected: &str, foreign: &str) {
    for name in ["project_get", "dataset_list"] {
        let own = tool(addr, token, name, &json!({"project":selected}));
        assert_eq!(
            own["result"]["structuredContent"]["outcome"], "applied",
            "{own}"
        );
        let denied = tool(addr, token, name, &json!({"project":foreign}));
        assert_eq!(denied["result"]["isError"], true, "{denied}");
    }
    let input = |project| json!({"project":project,"dataset":"private","query":r#"*[_id == "same"][0].title"#});
    let own = tool(addr, token, "groq_query", &input(selected));
    assert_eq!(
        own["result"]["structuredContent"]["result"], selected,
        "{own}"
    );
    let denied = tool(addr, token, "groq_query", &input(foreign));
    assert_eq!(denied["result"]["isError"], true, "{denied}");
    for name in ["project_list", "project_choices"] {
        let hidden = tool(addr, token, name, &json!({}));
        assert!(hidden["error"].is_object(), "{hidden}");
    }
}

fn prepare_content(db: &str, projects: &[&str]) {
    prepare(db, projects);
    for &id in projects {
        let doc = json!({"_id":"same","_type":"post","title":id});
        let note = json!({"_id":"note","_type":"memo","title":format!("{id}-internal")});
        let draft = json!({"_id":"drafts.same","_type":"post","title":format!("{id}-draft")});
        let hidden =
            json!({"_id":"drafts.note","_type":"memo","title":format!("{id}-internal-draft")});
        let dir = crate::import_cli::export(&format!("{doc}\n{note}\n{draft}\n{hidden}\n"));
        let out = crate::import_cli::import_into(db, dir.path(), id, "private", &[]);
        assert!(out.status.success(), "{out:?}");
    }
}

#[derive(Clone, Copy)]
enum Access {
    Viewer,
    PostsOnly,
}

fn private_titles(project: &str) -> Value {
    json!({"project":project,"dataset":"private","query":"(* | order(_id asc))[].title"})
}

fn constant_query(project: &str) -> Value {
    json!({"project":project,"dataset":"d1","query":"1+1"})
}

fn perspective_query(project: &str, perspective: &str) -> Value {
    let mut args = private_titles(project);
    args["perspective"] = json!(perspective);
    args
}

fn check_perspectives(addr: SocketAddr, token: &str, project: &str, access: Access) {
    let draft = format!("{project}-draft");
    let note = format!("{project}-internal");
    let hidden = format!("{note}-draft");
    let (preview, raw) = match access {
        Access::Viewer => (
            json!([hidden, draft]),
            json!([hidden, draft, note, project]),
        ),
        Access::PostsOnly => (json!([draft]), json!([draft, project])),
    };
    for (mode, expected) in [("drafts", preview), ("raw", raw)] {
        let reply = tool(addr, token, "groq_query", &perspective_query(project, mode));
        assert_eq!(
            reply["result"]["structuredContent"]["result"], expected,
            "{reply}"
        );
        if matches!(access, Access::PostsOnly) {
            assert!(!reply.to_string().contains(&note), "{reply}");
        }
    }
    let invalid = "invalid perspective";
    let reply = tool(
        addr,
        token,
        "groq_query",
        &perspective_query(project, invalid),
    );
    assert_eq!(reply["result"]["isError"], true, "{reply}");
    assert!(!reply.to_string().contains(invalid), "{reply}");
}

fn check_content(addr: SocketAddr, token: &str, project: &str, access: Access) {
    check_perspectives(addr, token, project, access);
    let get = json!({"project":project,"dataset":"private","id":"note"});
    let doc = tool(addr, token, "document_get", &get);
    let groq = tool(addr, token, "groq_query", &private_titles(project));
    let result = &doc["result"]["structuredContent"]["result"];
    let titles = &groq["result"]["structuredContent"]["result"];
    let note = format!("{project}-internal");
    match access {
        Access::Viewer => {
            assert_eq!(result["documents"][0]["title"], note, "{doc}");
            assert_eq!(titles, &json!([note, project]), "{groq}");
        }
        Access::PostsOnly => {
            assert_eq!(result["documents"], json!([]), "{doc}");
            assert_eq!(
                result["omitted"],
                json!([{"id":"note","reason":"existence"}]),
                "{doc}"
            );
            assert_eq!(titles, &json!([project]), "{groq}");
            for reply in [doc, groq] {
                assert!(!reply.to_string().contains(&note), "{reply}");
            }
        }
    }
}

fn check_without_membership(addr: SocketAddr, token: &str, project: &str) {
    for (name, args) in [
        ("groq_query", constant_query(project)),
        ("groq_query", private_titles(project)),
        ("groq_query", perspective_query(project, "raw")),
        (
            "document_get",
            json!({"project":project,"dataset":"private","id":"same"}),
        ),
    ] {
        let denied = tool(addr, token, name, &args);
        assert_eq!(denied["result"]["isError"], true, "{denied}");
        assert!(
            denied["result"].get("structuredContent").is_none(),
            "{denied}"
        );
        assert!(!denied.to_string().contains("-internal"), "{denied}");
    }
}

fn check_unauthorized(addr: SocketAddr, token: &str, project: &str) {
    let args = constant_query(project);
    let denied = post(
        addr,
        HOST,
        Some(token),
        &json!({"name":"groq_query","arguments":args}),
    );
    assert_eq!(denied.status(), StatusCode::UNAUTHORIZED);
}

async fn check_revocation(db: &str, store: &Store, addr: SocketAddr, p1: &str, p2: &str) {
    let user = USER.parse().unwrap();
    assert!(
        store
            .access()
            .memberships()
            .remove(&"p1".parse().unwrap(), &user)
            .await
            .unwrap()
    );
    check_without_membership(addr, p1, "p1");
    check_content(addr, p2, "p2", Access::Viewer);
    // Only p1 sees the unlink. Its refused credential is cached, so prove
    // account disablement with the still-valid p2 grant after relinking.
    identity(db, "unlink-identity");
    check_unauthorized(addr, p1, "p1");
    identity(db, "link-identity");
    check_content(addr, p2, "p2", Access::Viewer);
    store.access().users().disable(&user).await.unwrap();
    check_unauthorized(addr, p2, "p2");
}

#[sqlx::test(migrations = false)]
async fn concurrent_project_grants_on_one_account_never_change_each_other(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let db = url_of(&connect);
    let projects = ["p1", "p2", "p3"];
    prepare_content(&db, &projects);
    let store = link_reader(&db, pool, connect).await;
    grant_role(&db, "p2", "viewer");
    let (keys, sign) = issuer();
    let (listener, addr) = start(&db, &content_flags(&keys)).await;
    check_metadata(addr, CONTENT_SCOPE);
    let no_project = list(addr, Some(&sign(CONTENT_SCOPE, None)));
    assert_eq!(no_project.status(), StatusCode::UNAUTHORIZED);
    let discovery = list(addr, Some(&sign(SCOPE, Some("p1"))));
    assert_eq!(discovery.status(), StatusCode::FORBIDDEN);
    let unjoined = sign(CONTENT_SCOPE, Some("p3"));
    check_without_membership(addr, &unjoined, "p3");
    let p1 = sign(CONTENT_SCOPE, Some("p1"));
    let p2 = sign(CONTENT_SCOPE, Some("p2"));
    std::thread::scope(|threads| {
        threads.spawn(|| check_project(addr, &p1, "p1", "p2"));
        threads.spawn(|| check_project(addr, &p2, "p2", "p1"));
    });
    check_content(addr, &p1, "p1", Access::Viewer);
    restrict_to_posts(&db, "p1");
    std::thread::scope(|threads| {
        threads.spawn(|| check_content(addr, &p1, "p1", Access::PostsOnly));
        threads.spawn(|| check_content(addr, &p2, "p2", Access::Viewer));
    });
    check_revocation(&db, &store, addr, &p1, &p2).await;
    listener.terminate().await;
}

async fn compare_query(
    http: &TestServer,
    session: &SessionToken,
    addr: SocketAddr,
    grant: &str,
    project: &str,
    title: &str,
) {
    let query = "[identity(), $tag, (* | order(_id asc))[].title]";
    let params = json!({"tag":"bound"});
    let body = json!({"query":query,"params":params});
    let bearer = format!("Bearer {}", session.expose());
    let draft = format!("{title}-draft");
    for (mode, titles) in [
        ("published", json!([title])),
        ("drafts", json!([draft])),
        ("raw", json!([draft, title])),
    ] {
        let response = http
            .send(
                "POST",
                &format!("{project}.localhost"),
                &format!("/v2025-02-19/data/query/private?perspective={mode}"),
                &[
                    ("authorization", &bearer),
                    ("content-type", "application/json"),
                ],
                body.to_string(),
            )
            .await;
        assert_eq!(response.status, StatusCode::OK);
        let wire: Value = serde_json::from_slice(&response.body).unwrap();
        assert_eq!(
            wire["result"],
            json!([USER, "bound", titles]),
            "{project} {mode}"
        );
        let args = json!({"project":project,"dataset":"private","perspective":mode,
            "query":query,"params":params});
        let reply = tool(addr, grant, "groq_query", &args);
        assert_eq!(
            reply["result"]["structuredContent"],
            json!({"outcome":"applied", "result":wire["result"]}),
            "{project} {mode}"
        );
    }
}

#[sqlx::test(migrations = false)]
async fn groq_matches_http_when_one_project_redefines_the_shared_role_name(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let db = url_of(&connect);
    let projects = ["p1", "p2"];
    prepare_content(&db, &projects);
    let store = link_reader(&db, pool, connect).await;
    for project in projects {
        restrict_to_posts(&db, project);
    }
    let (keys, sign) = issuer();
    let (listener, addr) = start(&db, &content_flags(&keys)).await;
    let (http, session) = http_reader(store).await;
    let grants = projects.map(|id| sign(CONTENT_SCOPE, Some(id)));
    for (id, grant) in projects.into_iter().zip(&grants) {
        compare_query(&http, &session, addr, grant, id, id).await;
    }
    // Reuse both grants and the HTTP session without editing either membership.
    set_read_filter(&db, "p1", r#"_type == "memo""#);
    compare_query(&http, &session, addr, &grants[0], "p1", "p1-internal").await;
    compare_query(&http, &session, addr, &grants[1], "p2", "p2").await;
    http.shutdown().await;
    listener.terminate().await;
}
