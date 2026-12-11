//! `dataset.create`, `dataset.edit` and `dataset.delete` through the
//! service pipeline over a real store: the lifecycle, dry runs and audit
//! rows (here), who may run them (`access`), the description and embeddings
//! settings Sanity's HTTP route sends (`details`), what a delete removes
//! and what a refused change leaves (`delete`), and stale confirmations and
//! audit rollbacks (`confirm`).

mod access;
mod confirm;
mod delete;
mod details;
mod fork;
mod mirror;

use liberty_manage::datasets::{Create, Delete, Edit, Embeddings, Summary, Visibility};
use liberty_manage::{Confirm, Error, Mode, Outcome, ProjectRole, ValidationError};
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::fake::{Lake, applied, mcp, project_member, refused, robot};

fn create(project: &str, dataset: &str, acl_mode: Visibility) -> Create {
    Create {
        project: project.parse().unwrap(),
        dataset: dataset.parse().unwrap(),
        acl_mode,
        description: None,
        embeddings: Embeddings::default(),
    }
}

fn edit(project: &str, dataset: &str, acl_mode: Visibility) -> Edit {
    Edit {
        project: project.parse().unwrap(),
        dataset: dataset.parse().unwrap(),
        acl_mode: Some(acl_mode),
        description: None,
    }
}

fn delete(project: &str, dataset: &str) -> Delete {
    Delete {
        project: project.parse().unwrap(),
        dataset: dataset.parse().unwrap(),
    }
}

fn summary(name: &str, acl_mode: &str) -> Summary {
    Summary {
        name: name.parse().unwrap(),
        acl_mode: acl_mode.parse().unwrap(),
    }
}

/// The visibility of each live dataset of `project`, by name.
async fn stored(lake: &Lake, project: &str) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT name || ' ' || acl_mode FROM datasets
         WHERE project_id = $1 AND deleted_at IS NULL ORDER BY name",
    )
    .bind(project)
    .fetch_all(lake.pool())
    .await
    .unwrap()
}

/// A store where robot `admin` administers `p1`.
async fn lake(pool: PgPoolOptions, connect: PgConnectOptions) -> Lake {
    let admin = project_member("p1", &[ProjectRole::Administrator]);
    Lake::new(pool, connect, &[("admin", admin)]).await
}

#[sqlx::test(migrations = false)]
async fn dataset_create_edit_delete_round_trip(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let admin = mcp(&robot("admin"));

    let planned = service
        .run(
            &admin,
            create("p1", "staging", Visibility::Private),
            Mode::DryRun,
            None,
        )
        .await;
    let Ok(Outcome::WouldApply(event)) = planned else {
        panic!("{planned:?}");
    };
    let change = serde_json::to_value(event.change()).unwrap();
    assert_eq!(
        change,
        json!({"after": {"dataset": "staging", "aclMode": "private"}})
    );
    assert_eq!(
        stored(&lake, "p1").await,
        ["production public"],
        "a dry run writes nothing"
    );

    let made = applied(
        &service,
        &admin,
        create("p1", "staging", Visibility::Private),
        None,
    )
    .await;
    assert_eq!(made.unwrap(), summary("staging", "private"));
    let opened = applied(
        &service,
        &admin,
        edit("p1", "staging", Visibility::Public),
        None,
    )
    .await;
    assert_eq!(opened.unwrap().summary, summary("staging", "public"));
    assert_eq!(
        stored(&lake, "p1").await,
        ["production public", "staging public"]
    );

    let asked = applied(&service, &admin, delete("p1", "staging"), None).await;
    refused(asked, |error| {
        matches!(error, Error::ConfirmationRequired { .. })
    });
    let typed = Confirm::Typed("staging".to_owned());
    applied(&service, &admin, delete("p1", "staging"), Some(&typed))
        .await
        .unwrap();
    assert_eq!(stored(&lake, "p1").await, ["production public"]);

    let log = lake.log().await;
    let rows: Vec<(String, String, Value)> = log
        .committed
        .iter()
        .map(|row| {
            assert_eq!(
                (row.actor_id.as_str(), row.project_id.as_deref()),
                ("admin", Some("p1"))
            );
            let change = serde_json::from_str(row.change.as_deref().unwrap()).unwrap();
            (row.command.clone(), row.target.clone(), change)
        })
        .collect();
    assert_eq!(
        rows,
        [
            (
                "dataset.create".into(),
                "staging".into(),
                json!({"after": {"dataset": "staging", "aclMode": "private"}})
            ),
            (
                "dataset.edit".into(),
                "staging".into(),
                json!({"before": {"dataset": "staging"}, "after": {"dataset": "staging", "aclMode": "public"}})
            ),
            (
                "dataset.delete".into(),
                "staging".into(),
                json!({"before": {"dataset": "staging"}})
            ),
        ],
        "ids and visibility only"
    );
}

#[sqlx::test(migrations = false)]
async fn dataset_inputs_are_checked_before_any_store_call(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let admin = mcp(&robot("admin"));
    for (name, input) in [
        (
            "dataset.create",
            json!({"project": "p1", "dataset": "x", "acl_mode": "custom"}),
        ),
        (
            "dataset.create",
            json!({"project": "p1", "dataset": "Not A Name"}),
        ),
        (
            "dataset.delete",
            json!({"project": "p1", "dataset": "production", "force": true}),
        ),
    ] {
        let result = service
            .run_named(&admin, name, input, Mode::Apply, None)
            .await;
        refused(result, |error| {
            matches!(error, Error::Invalid(ValidationError::Input(_)))
        });
    }
    let unchanged = json!({"project": "p1", "dataset": "production"});
    let result = service
        .run_named(&admin, "dataset.edit", unchanged, Mode::Apply, None)
        .await;
    refused(result, |error| {
        matches!(
            error,
            Error::Invalid(ValidationError::Field {
                field: "acl_mode",
                ..
            })
        )
    });
    let defaulted = json!({"project": "p1", "dataset": "open"});
    let made = service
        .run_named(&admin, "dataset.create", defaulted, Mode::Apply, None)
        .await
        .unwrap();
    assert!(matches!(made, Outcome::Applied(_)), "{made:?}");
    assert_eq!(
        stored(&lake, "p1").await,
        ["open public", "production public"]
    );
    assert!(
        lake.log().await.denied.is_empty(),
        "an input error is no denial"
    );
}
