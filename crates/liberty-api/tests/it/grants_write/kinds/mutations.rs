//! `/data/mutate`: each mutation kind against its own permission and the
//! filter on the document before and after it.

use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::matrix::{Callers, Source, allowed, doc, refused, seed};
use crate::grants_write::fixture::{MUTATE_D1, WriteGrantEnv};

fn one(mutation: &Value) -> Value {
    json!({ "mutations": [mutation] })
}

#[sqlx::test]
async fn create_kinds_need_create_on_the_document_after(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let env = WriteGrantEnv::new(pool, &connect, &[]).await;
    for source in Source::BOTH {
        let who = Callers::new(&env, source).await;
        for kind in ["create", "createOrReplace", "createIfNotExists"] {
            let id = source.id(&format!("{kind}-new"));
            // No `create`: an update-only role may not bring a document into being.
            let news = one(&json!({ kind: doc(&id, "news") }));
            refused(&env, MUTATE_D1, &who.updater, news.clone(), &[&id]).await;
            // Outside the filter after the write.
            let sports = one(&json!({ kind: doc(&id, "sports") }));
            refused(&env, MUTATE_D1, &who.creator, sports, &[&id]).await;
            allowed(&env, MUTATE_D1, &who.creator, news).await;
            assert_eq!(env.doc_raw("d1", &id).await["section"], json!("news"));
        }
    }
}

#[sqlx::test]
async fn create_or_replace_of_a_present_document_is_an_update(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let env = WriteGrantEnv::new(pool, &connect, &[]).await;
    for source in Source::BOTH {
        let who = Callers::new(&env, source).await;
        let (inside, outside) = (source.id("inside"), source.id("outside"));
        seed(&env, &[doc(&inside, "news"), doc(&outside, "sports")]).await;
        let replace = |id: &str, section: &str| one(&json!({"createOrReplace": doc(id, section)}));
        // `create` alone does not replace a present document.
        let keep = replace(&inside, "news");
        refused(&env, MUTATE_D1, &who.creator, keep.clone(), &[&inside]).await;
        // The document before is outside the filter.
        let pull_in = replace(&outside, "news");
        refused(&env, MUTATE_D1, &who.writer, pull_in, &[&outside]).await;
        // The document after would leave the filter.
        let push_out = replace(&inside, "sports");
        refused(&env, MUTATE_D1, &who.writer, push_out, &[&inside]).await;
        allowed(&env, MUTATE_D1, &who.updater, keep).await;
    }
}

#[sqlx::test]
async fn create_if_not_exists_of_a_present_document_needs_create_on_it(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let env = WriteGrantEnv::new(pool, &connect, &[]).await;
    for source in Source::BOTH {
        let who = Callers::new(&env, source).await;
        let (inside, outside) = (source.id("inside"), source.id("outside"));
        seed(&env, &[doc(&inside, "news"), doc(&outside, "sports")]).await;
        // A no-op on a document outside the filter would reveal that it exists.
        let probe = one(&json!({"createIfNotExists": doc(&outside, "news")}));
        refused(&env, MUTATE_D1, &who.creator, probe, &[&outside]).await;
        let noop = one(&json!({"createIfNotExists": doc(&inside, "news")}));
        refused(&env, MUTATE_D1, &who.updater, noop.clone(), &[&inside]).await;
        allowed(&env, MUTATE_D1, &who.creator, noop).await;
    }
}

#[sqlx::test]
async fn patch_needs_update_on_the_document_before_and_after(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let env = WriteGrantEnv::new(pool, &connect, &[]).await;
    for source in Source::BOTH {
        let who = Callers::new(&env, source).await;
        let (inside, outside) = (source.id("inside"), source.id("outside"));
        seed(&env, &[doc(&inside, "news"), doc(&outside, "sports")]).await;
        let patch = |id: &str, set: Value| one(&json!({"patch": {"id": id, "set": set}}));
        let retitle = patch(&inside, json!({"title": "v2"}));
        refused(&env, MUTATE_D1, &who.creator, retitle.clone(), &[&inside]).await;
        let before_outside = patch(&outside, json!({"section": "news"}));
        refused(&env, MUTATE_D1, &who.updater, before_outside, &[&outside]).await;
        let after_outside = patch(&inside, json!({"section": "sports"}));
        refused(&env, MUTATE_D1, &who.updater, after_outside, &[&inside]).await;
        allowed(&env, MUTATE_D1, &who.updater, retitle).await;
        assert_eq!(env.doc_raw("d1", &inside).await["title"], json!("v2"));
    }
}

#[sqlx::test]
async fn delete_needs_update_on_the_document_before(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let env = WriteGrantEnv::new(pool, &connect, &[]).await;
    for source in Source::BOTH {
        let who = Callers::new(&env, source).await;
        let (inside, outside) = (source.id("inside"), source.id("outside"));
        let queried = source.id("queried");
        let docs = [
            doc(&inside, "news"),
            doc(&outside, "sports"),
            doc(&queried, "news"),
        ];
        seed(&env, &docs).await;
        let delete = |id: &str| one(&json!({"delete": {"id": id}}));
        refused(&env, MUTATE_D1, &who.creator, delete(&inside), &[&inside]).await;
        refused(&env, MUTATE_D1, &who.updater, delete(&outside), &[&outside]).await;
        allowed(&env, MUTATE_D1, &who.updater, delete(&inside)).await;
        assert_eq!(env.doc_raw("d1", &inside).await, Value::Null);
        // By query: a document outside the filter is never selected.
        let by_query = json!({"delete": {"query": "*[_id in $ids]",
            "params": {"ids": [&outside, &queried]}}});
        allowed(&env, MUTATE_D1, &who.updater, one(&by_query)).await;
        assert_eq!(env.doc_raw("d1", &queried).await, Value::Null);
        assert_eq!(
            env.doc_raw("d1", &outside).await["section"],
            json!("sports")
        );
    }
}

#[sqlx::test]
async fn one_refused_mutation_refuses_the_whole_transaction(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let env = WriteGrantEnv::new(pool, &connect, &[]).await;
    for source in Source::BOTH {
        let who = Callers::new(&env, source).await;
        let (inside, outside, fresh) =
            (source.id("inside"), source.id("outside"), source.id("new"));
        seed(&env, &[doc(&inside, "news"), doc(&outside, "sports")]).await;
        let allowed_first = [
            json!({"create": doc(&fresh, "news")}),
            json!({"patch": {"id": &inside, "set": {"title": "v2"}}}),
        ];
        for last in [
            json!({"patch": {"id": &inside, "set": {"section": "sports"}}}),
            json!({"delete": {"id": &outside}}),
            json!({"create": doc(&source.id("other"), "sports")}),
        ] {
            let mut mutations = allowed_first.to_vec();
            mutations.push(last);
            let body = json!({ "mutations": mutations });
            refused(
                &env,
                MUTATE_D1,
                &who.writer,
                body,
                &[&inside, &outside, &fresh],
            )
            .await;
            assert_eq!(env.doc_raw("d1", &fresh).await, Value::Null);
        }
    }
}
