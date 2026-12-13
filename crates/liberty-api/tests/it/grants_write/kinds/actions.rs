//! `/data/actions`: each document and version action against the
//! permission of every write it expands to (`create` for a document that
//! comes into being, `update` for one that changes or goes) and the
//! filter on those documents before and after.

use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::matrix::{Callers, Source, allowed, doc, refused, seed};
use crate::grants_write::fixture::{ACTIONS_D1, WriteGrantEnv};

/// One action of `kind` with `fields`.
fn action(kind: &str, fields: Value) -> Value {
    let mut action = fields;
    action["actionType"] = json!(format!("sanity.action.document.{kind}"));
    json!({ "actions": [action] })
}

fn draft(id: &str) -> String {
    format!("drafts.{id}")
}

#[sqlx::test]
async fn publish_and_unpublish_check_both_sides(pool: PgPoolOptions, connect: PgConnectOptions) {
    let env = WriteGrantEnv::new(pool, &connect, &[]).await;
    for source in Source::BOTH {
        let who = Callers::new(&env, source).await;
        let (new, off, over) = (source.id("new"), source.id("off"), source.id("over"));
        seed(
            &env,
            &[doc(&draft(&new), "news"), doc(&draft(&off), "sports")],
        )
        .await;
        seed(&env, &[doc(&over, "sports"), doc(&draft(&over), "news")]).await;
        let publish =
            |id: &str| action("publish", json!({"draftId": draft(id), "publishedId": id}));
        // The published document comes into being: `create` on it.
        let ids = [draft(&new), new.clone()];
        let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
        refused(&env, ACTIONS_D1, &who.updater, publish(&new), &ids).await;
        // The draft is outside the filter.
        refused(&env, ACTIONS_D1, &who.writer, publish(&off), &[&off]).await;
        // The published document it replaces is outside the filter.
        refused(&env, ACTIONS_D1, &who.writer, publish(&over), &[&over]).await;
        allowed(&env, ACTIONS_D1, &who.writer, publish(&new)).await;
        assert_eq!(env.doc_raw("d1", &new).await["section"], json!("news"));

        let unpublish = |id: &str| {
            action(
                "unpublish",
                json!({"draftId": draft(id), "publishedId": id}),
            )
        };
        // The published document goes: `update` on it.
        refused(&env, ACTIONS_D1, &who.creator, unpublish(&new), &[&new]).await;
        refused(&env, ACTIONS_D1, &who.writer, unpublish(&over), &[&over]).await;
        allowed(&env, ACTIONS_D1, &who.writer, unpublish(&new)).await;
        assert_eq!(env.doc_raw("d1", &new).await, Value::Null);
        assert_eq!(
            env.doc_raw("d1", &draft(&new)).await["section"],
            json!("news")
        );
    }
}

#[sqlx::test]
async fn discard_and_delete_need_update_on_what_goes(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let env = WriteGrantEnv::new(pool, &connect, &[]).await;
    for source in Source::BOTH {
        let who = Callers::new(&env, source).await;
        let (inside, outside) = (source.id("inside"), source.id("outside"));
        let docs = [doc(&inside, "news"), doc(&draft(&inside), "news")];
        seed(&env, &docs).await;
        seed(
            &env,
            &[doc(&outside, "sports"), doc(&draft(&outside), "sports")],
        )
        .await;
        let discard = |id: &str| action("discard", json!({"draftId": draft(id)}));
        let (inside_draft, outside_draft) = (draft(&inside), draft(&outside));
        refused(
            &env,
            ACTIONS_D1,
            &who.creator,
            discard(&inside),
            &[&inside_draft],
        )
        .await;
        refused(
            &env,
            ACTIONS_D1,
            &who.updater,
            discard(&outside),
            &[&outside_draft],
        )
        .await;
        allowed(&env, ACTIONS_D1, &who.updater, discard(&inside)).await;
        assert_eq!(env.doc_raw("d1", &inside_draft).await, Value::Null);

        let delete = |id: &str| {
            action(
                "delete",
                json!({"publishedId": id, "includeDrafts": [draft(id)]}),
            )
        };
        refused(&env, ACTIONS_D1, &who.creator, delete(&inside), &[&inside]).await;
        let both = [outside.as_str(), outside_draft.as_str()];
        refused(&env, ACTIONS_D1, &who.updater, delete(&outside), &both).await;
        allowed(&env, ACTIONS_D1, &who.updater, delete(&inside)).await;
        assert_eq!(env.doc_raw("d1", &inside).await, Value::Null);
    }
}

#[sqlx::test]
async fn edit_and_replace_draft_keep_the_draft_inside_the_filter(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let env = WriteGrantEnv::new(pool, &connect, &[]).await;
    for source in Source::BOTH {
        let who = Callers::new(&env, source).await;
        let (inside, fresh) = (source.id("inside"), source.id("fresh"));
        seed(&env, &[doc(&draft(&inside), "news"), doc(&fresh, "news")]).await;
        let target = draft(&inside);
        let edit = |set: Value| {
            action(
                "edit",
                json!({"draftId": &target, "publishedId": &inside,
                "patch": {"set": set}}),
            )
        };
        refused(
            &env,
            ACTIONS_D1,
            &who.creator,
            edit(json!({"title": "v2"})),
            &[&target],
        )
        .await;
        let leave = edit(json!({"section": "sports"}));
        refused(&env, ACTIONS_D1, &who.writer, leave, &[&target]).await;
        allowed(&env, ACTIONS_D1, &who.updater, edit(json!({"title": "v2"}))).await;

        // `replaceDraft` of an absent draft creates it: `create` on it.
        let replace = |section: &str| {
            action(
                "replaceDraft",
                json!({"publishedId": &fresh,
                "attributes": doc(&draft(&fresh), section)}),
            )
        };
        let fresh_draft = draft(&fresh);
        refused(
            &env,
            ACTIONS_D1,
            &who.updater,
            replace("news"),
            &[&fresh_draft],
        )
        .await;
        refused(
            &env,
            ACTIONS_D1,
            &who.creator,
            replace("sports"),
            &[&fresh_draft],
        )
        .await;
        allowed(&env, ACTIONS_D1, &who.creator, replace("news")).await;
        assert_eq!(
            env.doc_raw("d1", &fresh_draft).await["section"],
            json!("news")
        );
    }
}

#[sqlx::test]
async fn version_actions_check_the_version_document(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let env = WriteGrantEnv::new(pool, &connect, &[]).await;
    let release = json!({"actions": [{"actionType": "sanity.action.release.create",
        "releaseId": "r1"}]});
    allowed(&env, ACTIONS_D1, &env.admin_token.clone(), release).await;
    for source in Source::BOTH {
        let who = Callers::new(&env, source).await;
        let (base, outside) = (source.id("base"), source.id("outside"));
        let (version, outside_version) = (
            format!("versions.r1.{base}"),
            format!("versions.r1.{outside}"),
        );
        seed(&env, &[doc(&outside_version, "sports")]).await;
        let create = |section: &str| {
            action(
                "version.create",
                json!({"publishedId": &base,
                "document": doc(&version, section)}),
            )
        };
        refused(&env, ACTIONS_D1, &who.updater, create("news"), &[&version]).await;
        refused(
            &env,
            ACTIONS_D1,
            &who.creator,
            create("sports"),
            &[&version],
        )
        .await;
        allowed(&env, ACTIONS_D1, &who.creator, create("news")).await;

        let replace = |section: &str| {
            action(
                "version.replace",
                json!({"document": doc(&version, section)}),
            )
        };
        refused(&env, ACTIONS_D1, &who.creator, replace("news"), &[&version]).await;
        refused(
            &env,
            ACTIONS_D1,
            &who.updater,
            replace("sports"),
            &[&version],
        )
        .await;
        allowed(&env, ACTIONS_D1, &who.updater, replace("news")).await;

        let discard = |id: &str| action("version.discard", json!({"versionId": id}));
        refused(
            &env,
            ACTIONS_D1,
            &who.creator,
            discard(&version),
            &[&version],
        )
        .await;
        let out = &outside_version;
        refused(&env, ACTIONS_D1, &who.updater, discard(out), &[out]).await;
        allowed(&env, ACTIONS_D1, &who.updater, discard(&version)).await;
        assert_eq!(env.doc_raw("d1", &version).await, Value::Null);

        // Marking a published document for unpublishing in a release
        // brings its version into being: `create` on it.
        seed(&env, &[doc(&base, "news")]).await;
        let unpublish = action(
            "version.unpublish",
            json!({"versionId": &version, "publishedId": &base}),
        );
        refused(
            &env,
            ACTIONS_D1,
            &who.updater,
            unpublish.clone(),
            &[&version],
        )
        .await;
        allowed(&env, ACTIONS_D1, &who.creator, unpublish).await;
        assert!(!env.doc_raw("d1", &version).await.is_null());
    }
}
