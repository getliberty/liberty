//! `graphql.list`, `graphql.validate`, `graphql.deploy` and
//! `graphql.undeploy` through the service pipeline over a real store: the
//! lifecycle, dry runs and audit rows (here), who may run them (`access`),
//! and what a refused or rolled-back change and a stale confirmation leave
//! (`changes`).

mod access;
mod changes;

use liberty_core::GraphqlLimits;
use liberty_manage::graphql::{
    Api, Deploy, List, SchemaChange, Specification, Undeploy, Validate, Validation,
};
use liberty_manage::{Confirm, Error, Mode, Outcome, ProjectRole, ValidationError};
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::fake::{Lake, applied, http, mcp, project_member, refused, robot};

const BLOG: &str = include_str!("../../../liberty-graphql/tests/specs/blog.json");

/// The blog specification as JSON.
fn blog() -> Value {
    serde_json::from_str(BLOG).unwrap()
}

/// The blog specification without `Post.title`: one breaking change.
fn without_title() -> Value {
    let mut spec = blog();
    for ty in spec["types"].as_array_mut().unwrap() {
        if ty["name"] == "Post" {
            let fields = ty["fields"].as_array_mut().unwrap();
            fields.retain(|field| field["fieldName"] != "title");
        }
    }
    spec
}

/// A specification no generation Liberty serves.
fn gen2() -> Value {
    json!({"generation": "gen2", "interfaces": [], "queries": [], "types": []})
}

fn spec(value: &Value) -> Specification {
    let raw = serde_json::value::to_raw_value(value).unwrap();
    Specification::compile(raw, &GraphqlLimits::DEFAULT)
}

fn deploy(project: &str, dataset: &str, schema: &Value) -> Deploy {
    Deploy {
        project: project.parse().unwrap(),
        dataset: dataset.parse().unwrap(),
        tag: "default".parse().unwrap(),
        enable_playground: true,
        schema: spec(schema),
    }
}

fn validate(project: &str, dataset: &str, schema: &Value) -> Validate {
    Validate {
        project: project.parse().unwrap(),
        dataset: dataset.parse().unwrap(),
        tag: "default".parse().unwrap(),
        schema: spec(schema),
    }
}

fn undeploy(project: &str, dataset: &str) -> Undeploy {
    Undeploy {
        project: project.parse().unwrap(),
        dataset: dataset.parse().unwrap(),
        tag: "default".parse().unwrap(),
    }
}

fn list(project: &str) -> List {
    List {
        project: project.parse().unwrap(),
    }
}

/// The deployed APIs of `project`, as `<dataset> <tag> <playground>`.
async fn stored(lake: &Lake, project: &str) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT dataset_name || ' ' || tag || ' ' || playground_enabled FROM graphql_apis
         WHERE project_id = $1 ORDER BY dataset_name, tag",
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

fn api_of(found: &Api) -> (String, String, String, bool) {
    (
        found.dataset.to_string(),
        found.tag.to_string(),
        found.generation.clone(),
        found.playground_enabled,
    )
}

#[sqlx::test(migrations = false)]
async fn deploy_list_validate_undeploy_round_trip(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let admin = mcp(&robot("admin"));

    let planned = service
        .run(
            &admin,
            deploy("p1", "production", &blog()),
            Mode::DryRun,
            None,
        )
        .await;
    let Ok(Outcome::WouldApply(event)) = planned else {
        panic!("{planned:?}");
    };
    let change = serde_json::to_value(event.change()).unwrap();
    let fields = json!({"dataset": "production", "tag": "default", "playgroundEnabled": true});
    assert_eq!(change, json!({"after": fields}));
    assert_eq!(
        stored(&lake, "p1").await,
        Vec::<String>::new(),
        "a dry run writes nothing"
    );

    let first = applied(
        &service,
        &admin,
        validate("p1", "production", &blog()),
        None,
    )
    .await;
    let unchanged = Validation::Valid {
        breaking: Vec::new(),
        dangerous: Vec::new(),
    };
    assert_eq!(first.unwrap(), unchanged, "nothing deployed: no change");

    let made = applied(&service, &admin, deploy("p1", "production", &blog()), None).await;
    let made = made.unwrap();
    let want = ("production".into(), "default".into(), "gen3".into(), true);
    assert_eq!(api_of(&made), want);
    let listed = applied(&service, &admin, list("p1"), None).await.unwrap();
    assert_eq!(listed.iter().map(api_of).collect::<Vec<_>>(), [want]);

    let same = applied(
        &service,
        &admin,
        validate("p1", "production", &blog()),
        None,
    )
    .await;
    assert_eq!(same.unwrap(), unchanged);
    let changed = applied(
        &service,
        &admin,
        validate("p1", "production", &without_title()),
        None,
    );
    let Validation::Valid { breaking, .. } = changed.await.unwrap() else {
        panic!("a valid specification");
    };
    let kinds: Vec<&str> = breaking
        .iter()
        .map(|c: &SchemaChange| c.kind.as_str())
        .collect();
    assert_eq!(kinds, ["FIELD_REMOVED"]);
    let invalid = applied(
        &service,
        &admin,
        validate("p1", "production", &gen2()),
        None,
    )
    .await;
    let Validation::Invalid { error } = invalid.unwrap() else {
        panic!("gen2 is invalid");
    };
    assert!(error.contains("gen2"), "{error}");

    let asked = applied(&service, &admin, undeploy("p1", "production"), None).await;
    let Err(Error::ConfirmationRequired(question)) = asked else {
        panic!("{asked:?}");
    };
    let answer = Confirm::Answered(question.answered());
    applied(
        &service,
        &admin,
        undeploy("p1", "production"),
        Some(&answer),
    )
    .await
    .unwrap();
    assert_eq!(stored(&lake, "p1").await, Vec::<String>::new());

    let rows: Vec<(String, String, Value)> = lake
        .log()
        .await
        .committed
        .iter()
        .map(|row| {
            assert_eq!(row.project_id.as_deref(), Some("p1"));
            let change = serde_json::from_str(row.change.as_deref().unwrap()).unwrap();
            (row.command.clone(), row.target.clone(), change)
        })
        .collect();
    let before = json!({"dataset": "production", "tag": "default"});
    assert_eq!(
        rows,
        [
            (
                "graphql.deploy".into(),
                "default".into(),
                json!({"after": fields})
            ),
            (
                "graphql.undeploy".into(),
                "default".into(),
                json!({"before": before})
            ),
        ],
        "reads are not audited; the specification never is"
    );
}

#[sqlx::test(migrations = false)]
async fn deploy_inputs_are_checked_before_any_store_call(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let service = lake.service();
    let admin = http(&robot("admin"));
    let invalid = applied(&service, &admin, deploy("p1", "production", &gen2()), None).await;
    refused(invalid, |error| {
        matches!(
            error,
            Error::Invalid(ValidationError::Field { field: "schema", reason }) if reason.contains("gen2")
        )
    });
    let admin = mcp(&robot("admin"));
    let unknown = json!({"project": "p1", "dataset": "production", "tag": "default",
                         "schema": blog(), "generation": "gen3"});
    let result = service
        .run_named(&admin, "graphql.deploy", unknown, Mode::Apply, None)
        .await;
    refused(result, |error| {
        matches!(error, Error::Invalid(ValidationError::Input(_)))
    });
    assert_eq!(stored(&lake, "p1").await, Vec::<String>::new());
    assert_eq!(lake.log().await.committed.len(), 0, "nothing was audited");

    // Over MCP the specification is built from the command's JSON input.
    let named = json!({"project": "p1", "dataset": "production", "tag": "default",
                       "schema": blog()});
    let made = service
        .run_named(&admin, "graphql.deploy", named, Mode::Apply, None)
        .await
        .unwrap();
    assert!(matches!(made, Outcome::Applied(_)), "{made:?}");
    assert_eq!(stored(&lake, "p1").await, ["production default false"]);
}
