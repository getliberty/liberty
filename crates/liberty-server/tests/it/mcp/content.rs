//! Real local content access under a scoped robot token. Human review: ACLs.

use liberty_store::{RobotResourceKind, Store, StoreOptions};
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::{Pipe, create, finish, grant_admin, prepare, session, url_of};
use crate::import_cli::{export, import_into};

fn query(project: &str) -> Value {
    json!({"name":"groq_query","arguments":{
        "project":project,"dataset":"private",
        "query":"*[_type == $type].title","params":{"type":"article"}
    }})
}

async fn check_reads(pipe: &mut Pipe) {
    let get = json!({"name":"document_get","arguments":{
        "project":"p1","dataset":"private","id":"a"
    }});
    let reply = pipe.request(2, "tools/call", get).await;
    assert_eq!(
        reply["result"]["structuredContent"]["result"]["documents"][0]["title"],
        "private-content-canary",
        "{reply}"
    );
    let reply = pipe.request(3, "tools/call", query("p1")).await;
    assert_eq!(
        reply["result"]["structuredContent"]["result"],
        json!(["private-content-canary"]),
        "{reply}"
    );
    let mut invalid = query("p1");
    invalid["arguments"]["query"] = json!("*[_type== 'private-content-canary' &&");
    for (id, args) in [(4, query("p2")), (5, invalid)] {
        let reply = pipe.request(id, "tools/call", args).await;
        assert_eq!(reply["result"]["isError"], true, "{reply}");
        assert!(!reply.to_string().contains("private-content-canary"));
    }
}

#[sqlx::test(migrations = false)]
async fn local_reads_require_live_membership_even_for_instance_admins(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let url = url_of(&connect);
    prepare(&url, &["p1", "p2"]);
    let dir = export(concat!(
        r#"{"_id":"a","_type":"article","title":"private-content-canary"}"#,
        "\n",
        r#"{"_id":"drafts.a","_type":"article","title":"preview"}"#,
        "\n"
    ));
    let out = import_into(&url, dir.path(), "p1", "private", &[]);
    assert!(out.status.success(), "{out:?}");
    let token = create(&url, "p1", "viewer", "local reader");
    let store = Store::from_pool(pool.connect_lazy_with(connect), StoreOptions::TEST).unwrap();
    let robot = grant_admin(&url, &store).await;
    let (child, mut pipe) = session(&url, &token, &["--content-project", "p1"]).await;
    check_reads(&mut pipe).await;
    assert!(
        store
            .access()
            .robot_memberships()
            .remove(&robot, RobotResourceKind::Project, "p1")
            .await
            .unwrap()
    );
    let refused = pipe.request(6, "tools/call", query("p1")).await;
    assert_eq!(refused["result"]["isError"], true, "{refused}");
    assert!(!refused.to_string().contains("private-content-canary"));
    finish(child, pipe, &token).await;
}
