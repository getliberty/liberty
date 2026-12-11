//! The description and embeddings settings Sanity's HTTP route sends with
//! `dataset.create` and `dataset.edit`: kept in the store, never in an
//! audit row; `dataset.list` shows a description to its editors only.

use liberty_manage::datasets::{Create, Edit, Embeddings, List, Visibility};
use liberty_manage::{Error, ProjectRole, ValidationError};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::{applied, create, edit, lake, summary};
use crate::fake::{Lake, mcp, project_member, refused, robot};

#[sqlx::test(migrations = false)]
async fn the_list_shows_descriptions_to_who_may_edit_them(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let admin = project_member("p1", &[ProjectRole::Administrator]);
    let viewer = project_member("p1", &[ProjectRole::Viewer]);
    let lake = Lake::new(pool, connect, &[("admin", admin), ("viewer", viewer)]).await;
    let service = lake.service();
    let described = Create {
        description: Some("QA notes".to_owned()),
        ..create("p1", "notes", Visibility::Private)
    };
    applied(&service, &mcp(&robot("admin")), described, None)
        .await
        .unwrap();
    let list = || List {
        after: None,
        limit: None,
        project: "p1".parse().unwrap(),
    };
    let listed = |caller: &str| {
        let ctx = mcp(&robot(caller));
        let service = &service;
        let list = list();
        async move {
            let rows = applied(service, &ctx, list, None).await.unwrap();
            serde_json::to_value(rows).unwrap()
        }
    };
    assert_eq!(
        listed("admin").await,
        serde_json::json!([
            {"name": "notes", "aclMode": "private", "description": "QA notes"},
            {"name": "production", "aclMode": "public", "description": null},
        ])
    );
    assert_eq!(
        listed("viewer").await,
        serde_json::json!([
            {"name": "notes", "aclMode": "private"},
            {"name": "production", "aclMode": "public"},
        ]),
        "a viewer sees no description, not even that there is none"
    );
}

/// Sanity's HTTP route sends a description and embeddings settings with a
/// create, and a description with an edit: kept in the store, never in the
/// audit row.
#[sqlx::test(migrations = false)]
async fn description_and_embeddings_are_stored_never_audited(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let admin = mcp(&robot("admin"));
    let made = Create {
        description: Some("secret notes".to_owned()),
        embeddings: Embeddings {
            enabled: true,
            projection: Some("{title}".to_owned()),
        },
        ..create("p1", "notes", Visibility::Public)
    };
    applied(&service, &admin, made, None).await.unwrap();
    let described = || async {
        sqlx::query_as::<_, (Option<String>, Option<String>, Option<String>)>(
            "SELECT d.description, e.projection, e.status FROM datasets d
             LEFT JOIN dataset_embeddings e USING (dataset_id)
             WHERE d.project_id = 'p1' AND d.name = 'notes' AND d.deleted_at IS NULL",
        )
        .fetch_one(lake.pool())
        .await
        .unwrap()
    };
    let ready = (
        Some("secret notes".to_owned()),
        Some("{title}".to_owned()),
        Some("ready".to_owned()),
    );
    assert_eq!(described().await, ready);

    let cleared = Edit {
        acl_mode: None,
        description: Some(None),
        ..edit("p1", "notes", Visibility::Public)
    };
    let edited = applied(&service, &admin, cleared, None).await.unwrap();
    assert_eq!(edited.summary, summary("notes", "public"));
    assert_eq!(edited.description, None);
    assert_eq!(described().await.0, None, "null removes the description");

    let too_long = Create {
        embeddings: Embeddings {
            enabled: false,
            projection: Some(
                "x".repeat(liberty_core::Limits::DEFAULT.settings.max_value_bytes + 1),
            ),
        },
        ..create("p1", "long", Visibility::Public)
    };
    refused(applied(&service, &admin, too_long, None).await, |error| {
        matches!(
            error,
            Error::Invalid(ValidationError::Field {
                field: "embeddings.projection",
                ..
            })
        )
    });
    let audited = format!("{:?}", lake.log().await.committed);
    assert!(!audited.contains("secret notes"), "{audited}");
}
