//! The lifecycle of a hook, its dry run, its audit rows, and its secret:
//! answered once, stored sealed, never audited or listed.

use liberty_manage::{Mode, Outcome};
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::support::{applied, create, delete, lake, list, service, stored, update};
use crate::fake::{http, robot};

const SECRET: &str = "hunter2-signing-secret";
const TOKEN: &str = "Bearer hunter3-header-token";

#[sqlx::test(migrations = false)]
async fn hook_create_list_update_delete_round_trip(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = lake(pool, connect).await;
    let dir = tempfile::tempdir().unwrap();
    let service = service(&lake, dir.path()).await;
    let admin = http(&robot("admin"));
    let input = || {
        create(
            "p1",
            json!({"secret": SECRET, "headers": [{"name": "Authorization", "value": TOKEN}]}),
        )
    };

    let planned = service.run(&admin, input(), Mode::DryRun, None).await;
    let Ok(Outcome::WouldApply(event)) = planned else {
        panic!("{planned:?}");
    };
    let plan = serde_json::to_value(event.change()).unwrap();
    assert_eq!(plan["after"]["dataset"], "production");
    assert_eq!(plan["after"]["hasSecret"], true);
    assert_eq!(
        stored(&lake, SECRET).await.0,
        Vec::<String>::new(),
        "a dry run writes nothing"
    );

    let made = applied(&service, &admin, input(), None).await.unwrap();
    assert_eq!(
        made.secret
            .as_ref()
            .map(liberty_manage::hooks::SecretText::expose),
        Some(SECRET),
        "answered once"
    );
    let hook = made.hook;
    assert_eq!(
        (
            hook.name.as_str(),
            hook.url.as_str(),
            hook.http_method.as_str()
        ),
        ("Deploy", "https://hooks.example.test/in", "POST")
    );
    assert_eq!(hook.rule.on, ["create", "update"]);
    assert!(hook.has_secret && !hook.disabled);
    let (rows, leaked) = stored(&lake, SECRET).await;
    assert_eq!(rows, ["p1 Deploy true"]);
    assert!(!leaked, "the secret is stored sealed");
    assert!(!stored(&lake, "hunter3").await.1, "header values too");

    let listed = applied(&service, &admin, list("p1"), None).await.unwrap();
    assert_eq!(listed, std::slice::from_ref(&hook));
    let answer = serde_json::to_string(&listed).unwrap();
    assert!(!answer.contains(SECRET), "never listed: {answer}");
    assert!(
        answer.contains(TOKEN),
        "headers are answered to webhook readers"
    );

    let id = hook.id.to_string();
    let renamed = update(
        "p1",
        &id,
        json!({"name": "Rebuild", "secret": null, "disabled": true}),
    );
    let changed = applied(&service, &admin, renamed, None).await.unwrap();
    assert_eq!(
        (changed.name.as_str(), changed.has_secret, changed.disabled),
        ("Rebuild", false, true)
    );
    assert_eq!(changed.headers, hook.headers, "headers left out are kept");
    assert_eq!(changed.url, hook.url);

    applied(&service, &admin, delete("p1", &id), None)
        .await
        .unwrap();
    assert_eq!(
        applied(&service, &admin, list("p1"), None).await.unwrap(),
        []
    );
    let (rows, _) = stored(&lake, SECRET).await;
    assert_eq!(rows, ["p1 Rebuild false"], "a deleted hook keeps its row");

    let log = lake.log().await;
    let rows: Vec<(String, Value)> = log
        .committed
        .iter()
        .map(|row| {
            let change = row.change.as_deref().unwrap();
            for hidden in [
                "hunter2",
                "hunter3",
                "hooks.example.test",
                "Deploy",
                "Rebuild",
            ] {
                assert!(!change.contains(hidden), "{hidden} audited: {change}");
            }
            (row.command.clone(), serde_json::from_str(change).unwrap())
        })
        .collect();
    let after = json!({"id": id, "dataset": "production", "disabled": false, "hasSecret": true});
    let updated = json!({"id": id, "dataset": "production", "disabled": true, "hasSecret": false});
    assert_eq!(
        rows,
        [
            ("hook.create".to_owned(), json!({"after": after})),
            (
                "hook.update".to_owned(),
                json!({"before": after, "after": updated})
            ),
            ("hook.delete".to_owned(), json!({"before": {"id": id}})),
        ],
        "ids, datasets and flags only; reads are not audited"
    );
}

#[sqlx::test(migrations = false)]
async fn an_unsigned_hook_needs_no_key_file(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = lake(pool, connect).await;
    let service = lake.service().with_resolver(super::support::names());
    let admin = http(&robot("admin"));
    let made = applied(
        &service,
        &admin,
        create("p1", json!({"dataset": "*"})),
        None,
    )
    .await
    .unwrap();
    assert!(made.secret.is_none() && !made.hook.has_secret);
    assert_eq!(made.hook.dataset, "*", "every dataset of the project");
    for sealed in [
        json!({"name": "Signed", "secret": SECRET}),
        json!({"name": "Headed", "headers": [{"name": "X-Token", "value": "t"}]}),
    ] {
        let refused = applied(&service, &admin, create("p1", sealed), None).await;
        assert!(
            matches!(refused, Err(liberty_manage::Error::KeysUnavailable)),
            "{refused:?}"
        );
    }
    assert_eq!(
        stored(&lake, SECRET).await.0,
        ["p1 Deploy true"],
        "nothing stored in clear"
    );
}
