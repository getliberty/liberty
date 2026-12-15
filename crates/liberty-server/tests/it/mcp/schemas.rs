//! Schema reads over the real project and admin transports.

use liberty_store::Store;
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::{create, finish, grant_admin, prepare, session, url_of};

#[sqlx::test(migrations = false)]
async fn workspace_schemas_are_readable_in_both_stdio_scopes(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    use liberty_core::DatasetScope;
    use liberty_store::{ManifestDeployment, StoreOptions, WorkspaceManifest};
    let url = url_of(&connect);
    prepare(&url, &["p1", "p2"]);
    let token = create(&url, "p1", "administrator", "schema reader");
    let store = Store::from_pool(pool.connect_lazy_with(connect), StoreOptions::TEST).unwrap();
    grant_admin(&url, &store).await;
    let dataset = DatasetScope {
        project: "p1".parse().unwrap(),
        dataset: "d1".parse().unwrap(),
    };
    let schema = json!([{"name":"post","type":"document","fields":[{"name":"title","type":"string"}]},{"name":"other","type":"string"}]);
    let manifest = WorkspaceManifest {
        id: "_.schemas.default.tag.preview".parse().unwrap(),
        name: "default".into(),
        title: None,
        tag: Some("preview".into()),
        version: "2025-05-01".into(),
        schema: schema.to_string(),
    };
    assert_eq!(
        store
            .catalog()
            .deploy_manifest(&dataset, &manifest)
            .await
            .unwrap(),
        ManifestDeployment::Applied
    );
    for scope in [&["--project", "p1"][..], &["--admin"][..]] {
        let (child, mut pipe) = session(&url, &token, scope).await;
        let list = json!({"name":"schema_list","arguments":{"project":"p1","dataset":"d1"}});
        let reply = pipe.request(2, "tools/call", list).await;
        let entries = &reply["result"]["structuredContent"]["result"];
        assert_eq!(
            entries,
            &json!([{"id":manifest.id,"workspace":manifest.name,"version":manifest.version,"tag":manifest.tag}]),
            "{reply}"
        );
        let mut get = json!({"name":"schema_get","arguments":{"project":"p1","dataset":"d1","id":entries[0]["id"]}});
        let reply = pipe.request(3, "tools/call", get.clone()).await;
        assert_eq!(
            reply["result"]["structuredContent"]["result"]["schema"], schema,
            "{reply}"
        );
        get["arguments"]["typeName"] = json!("post");
        let filtered = pipe.request(4, "tools/call", get).await;
        assert_eq!(
            filtered["result"]["structuredContent"]["result"]["schema"],
            json!([schema[0]])
        );
        finish(child, pipe, &token).await;
    }
}
