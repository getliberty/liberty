//! The instance's webhook network allowlist through the pipeline: the
//! local operator allows, lists and removes networks; a catch-all stored
//! before `hook.allow_network` refused one is listed, names itself in the
//! delivery policy's error, and can be removed; no remote caller reaches
//! any of the three. Human review: the SSRF guard.

use liberty_manage::hooks::{
    AllowNetwork, ListNetworks, NetworkAllowed, NetworkRemoved, RemoveNetwork,
};
use liberty_manage::webhook::stored_policy;
use liberty_manage::{Error, Mode};
use liberty_store::StoreError;
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::support::{applied, lake, service};
use crate::fake::{http, mcp, operator, refused, robot};

#[sqlx::test(migrations = false)]
async fn the_operator_allows_lists_and_removes_networks(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = lake(pool, connect).await;
    let dir = tempfile::tempdir().unwrap();
    let service = service(&lake, dir.path()).await;
    let ops = operator();
    // A catch-all stored before `hook.allow_network` refused one.
    sqlx::query("INSERT INTO webhook_network_allowlist (cidr, added_by) VALUES ('::/0', 'old')")
        .execute(lake.pool())
        .await
        .unwrap();
    let list = async || {
        applied(&service, &ops, ListNetworks {}, None)
            .await
            .unwrap()
    };
    let allow = |cidr: &str| AllowNetwork {
        cidr: cidr.to_owned(),
    };
    let remove = |cidr: &str| RemoveNetwork {
        cidr: cidr.to_owned(),
    };

    let added = applied(&service, &ops, allow("10.1.2.3/16"), None).await;
    let added = added.unwrap();
    assert_eq!(
        added,
        NetworkAllowed {
            cidr: "10.1.0.0/16".into(),
            added: true
        }
    );
    assert_eq!(list().await, ["10.1.0.0/16", "::/0"]);
    let Err(StoreError::InvalidStoredValue { value, reason, .. }) = stored_policy(list().await)
    else {
        panic!("a stored catch-all is refused");
    };
    assert_eq!(value, "::/0", "the error names the entry");
    assert!(reason.contains("hook.remove_network"), "{reason}");

    let removed = applied(&service, &ops, remove(" ::/0 "), None).await;
    let removed = removed.unwrap();
    assert_eq!(
        removed,
        NetworkRemoved {
            cidr: "::/0".into(),
            removed: true
        }
    );
    let again = applied(&service, &ops, remove("::/0"), None).await;
    assert_eq!(
        again.unwrap(),
        NetworkRemoved {
            cidr: "::/0".into(),
            removed: false
        }
    );
    assert_eq!(list().await, ["10.1.0.0/16"]);
    assert!(stored_policy(list().await).is_ok());
    let bad = applied(&service, &ops, remove("10.0.0.0"), None).await;
    refused(bad, |e| matches!(e, Error::Invalid(_)));

    let log = lake.log().await;
    let rows: Vec<(&str, Value)> = log
        .committed
        .iter()
        .map(|row| {
            (
                row.command.as_str(),
                serde_json::from_str(row.change.as_deref().unwrap()).unwrap(),
            )
        })
        .collect();
    assert_eq!(
        rows,
        [
            (
                "hook.allow_network",
                json!({"after": {"network": "10.1.0.0/16"}})
            ),
            (
                "hook.remove_network",
                json!({"before": {"network": "::/0"}})
            ),
            (
                "hook.remove_network",
                json!({"before": {"network": "::/0"}})
            ),
        ],
        "the network is audited; reads are not"
    );
}

#[sqlx::test(migrations = false)]
async fn no_remote_caller_reaches_the_allowlist(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = lake(pool, connect).await;
    let dir = tempfile::tempdir().unwrap();
    let service = service(&lake, dir.path()).await;
    let admin = robot("admin");
    for ctx in [http(&admin), mcp(&admin)] {
        for (name, input) in [
            ("hook.allow_network", json!({"cidr": "10.0.0.0/8"})),
            ("hook.remove_network", json!({"cidr": "10.0.0.0/8"})),
            ("hook.list_networks", json!({})),
        ] {
            let answer = service
                .run_named(&ctx, name, input, Mode::Apply, None)
                .await;
            refused(answer, |e| matches!(e, Error::NotOffered { .. }));
        }
    }
}
