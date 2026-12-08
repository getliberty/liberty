//! Seeding helpers for Bench GB1 (`grants_read`).

use std::convert::Infallible;
use std::sync::Arc;

use liberty_groq::{AttrPath, CompareOp, Constraint, Key, Scalar, parse};
use liberty_store::{DatasetHandle, DocumentBody, ReadAccess, ReadGrant, Store};
use sqlx::postgres::PgConnectOptions;
use sqlx::{Connection as _, PgConnection};

const TOTAL_POSTS: usize = 5_000;
const DRAFT_POSTS: usize = 2_500;
const OTHER_DOCS: usize = 2_500;

pub(crate) async fn recreate_bench_db(admin_url: &str) -> String {
    let base: PgConnectOptions = admin_url.parse().expect("valid DATABASE_URL");
    let mut admin = PgConnection::connect_with(&base)
        .await
        .expect("connect admin");
    sqlx::query("DROP DATABASE IF EXISTS liberty_bench_grants WITH (FORCE)")
        .execute(&mut admin)
        .await
        .expect("drop bench db");
    sqlx::query("CREATE DATABASE liberty_bench_grants")
        .execute(&mut admin)
        .await
        .expect("create bench db");
    admin.close().await.expect("close admin");
    let (prefix, _) = admin_url.rsplit_once('/').expect("DATABASE_URL has /db");
    format!("{prefix}/liberty_bench_grants")
}

pub(crate) async fn drop_bench_db(admin_url: &str) {
    let base: PgConnectOptions = admin_url.parse().expect("valid DATABASE_URL");
    let mut admin = PgConnection::connect_with(&base)
        .await
        .expect("connect admin for drop");
    sqlx::query("DROP DATABASE IF EXISTS liberty_bench_grants WITH (FORCE)")
        .execute(&mut admin)
        .await
        .expect("drop bench db");
    admin.close().await.expect("close admin");
}

pub(crate) async fn seed_documents(store: &Store, ds: &DatasetHandle) {
    let mut docs = Vec::with_capacity(TOTAL_POSTS + DRAFT_POSTS + OTHER_DOCS);
    for i in 0..TOTAL_POSTS {
        let id = format!("post-{i:05}");
        let status = if i % 2 == 0 { "published" } else { "internal" };
        let author = if i % 2 == 0 { "u-alice" } else { "u-bob" };
        let upd = format!(
            "2026-01-{:02}T{:02}:{:02}:{:02}Z",
            1 + (i % 28),
            (i / 3600) % 24,
            (i / 60) % 60,
            i % 60
        );
        let raw = format!(
            r#"{{"_id":"{id}","_type":"post","_rev":"r1","_createdAt":"{upd}","_updatedAt":"{upd}","title":"Post {i}","status":"{status}","author":{{"_ref":"{author}","_type":"reference"}}}}"#
        );
        docs.push(DocumentBody::from_json(raw).expect("valid post body"));
    }
    for i in 0..DRAFT_POSTS {
        let base = format!("post-{i:05}");
        let id = format!("drafts.{base}");
        let status = if i % 2 == 0 { "published" } else { "internal" };
        let author = if i % 2 == 0 { "u-alice" } else { "u-bob" };
        let upd = format!(
            "2026-02-{:02}T{:02}:{:02}:{:02}Z",
            1 + (i % 28),
            (i / 3600) % 24,
            (i / 60) % 60,
            i % 60
        );
        let raw = format!(
            r#"{{"_id":"{id}","_type":"post","_rev":"r2","_createdAt":"{upd}","_updatedAt":"{upd}","title":"Draft Post {i}","status":"{status}","author":{{"_ref":"{author}","_type":"reference"}}}}"#
        );
        docs.push(DocumentBody::from_json(raw).expect("valid draft body"));
    }
    for i in 0..OTHER_DOCS {
        let id = format!("secret-{i:05}");
        let upd = "2026-03-01T00:00:00Z";
        let raw = format!(
            r#"{{"_id":"{id}","_type":"secret","_rev":"r1","_createdAt":"{upd}","_updatedAt":"{upd}","title":"Secret {i}"}}"#
        );
        docs.push(DocumentBody::from_json(raw).expect("valid secret body"));
    }
    store
        .import(ds, docs.into_iter().map(Ok::<_, Infallible>), "u1")
        .await
        .expect("import bench docs");
}

fn build_exact_grant(filter: &str, constraint: Constraint, identity: Option<&str>) -> ReadAccess {
    let expr = Arc::new(parse(filter).expect("valid grant filter"));
    let grant = ReadGrant::from_compiled(
        Some(constraint),
        true,
        vec![(filter.to_owned(), expr)],
        liberty_groq::Caller {
            identity: identity.map(Arc::from),
            sanity: None,
        },
    );
    ReadAccess::Granted(grant)
}

pub(crate) fn make_grants() -> (ReadAccess, ReadAccess) {
    let type_post = Constraint::Compare {
        path: AttrPath::new(vec![Key::from("_type")]),
        op: CompareOp::Eq,
        value: Scalar::String(Arc::from("post")),
    };
    let grant_status = build_exact_grant(
        r#"_type == "post" && status == "published""#,
        Constraint::And(vec![
            type_post.clone(),
            Constraint::Compare {
                path: AttrPath::new(vec![Key::from("status")]),
                op: CompareOp::Eq,
                value: Scalar::String(Arc::from("published")),
            },
        ]),
        None,
    );
    let grant_identity = build_exact_grant(
        r#"_type == "post" && author._ref == $identity"#,
        Constraint::And(vec![
            type_post,
            Constraint::Compare {
                path: AttrPath::new(vec![Key::from("author"), Key::from("_ref")]),
                op: CompareOp::Eq,
                value: Scalar::String(Arc::from("u-alice")),
            },
        ]),
        Some("u-alice"),
    );
    (grant_status, grant_identity)
}
