//! GraphQL execution URL parameters: repeated and unknown query parameters on
//! `GET` and `POST /graphql/<dataset>/<tag>`.

use serde_json::json;

use super::super::steps::mutate;
use crate::oracle::probe::{Host, Http, Probe, Scratch, Step};

const EXEC: &str = "/v2023-08-01/graphql/<dataset>/default";
const DEPLOY: &str = "/v2025-09-19/apis/graphql/<dataset>/default";

/// Minimal gen3 GraphQL deploy spec (`Post` with `_id`, `title` and `allPost`).
fn minimal_graphql_spec() -> serde_json::Value {
    let doc_fields = vec![
        json!({"fieldName": "_id", "type": "ID", "isNullable": true}),
        json!({"fieldName": "_type", "type": "String", "isNullable": true}),
        json!({"fieldName": "_createdAt", "type": "Datetime", "isNullable": true}),
        json!({"fieldName": "_updatedAt", "type": "Datetime", "isNullable": true}),
        json!({"fieldName": "_rev", "type": "String", "isNullable": true}),
    ];
    let mut post_fields = doc_fields.clone();
    post_fields.push(json!({"fieldName": "_key", "type": "String"}));
    post_fields.push(json!({"fieldName": "title", "type": "String"}));
    json!({
        "generation": "gen3",
        "interfaces": [{"kind": "Interface", "name": "Document", "fields": doc_fields}],
        "queries": [{
            "fieldName": "allPost", "filter": "_type == \"post\"",
            "type": {"kind": "List", "isNullable": false, "children": {"type": "Post", "isNullable": false}},
            "args": [
                {"name": "where", "type": "PostFilter", "isFieldFilter": true},
                {"name": "limit", "type": "Int", "isFieldFilter": false},
                {"name": "offset", "type": "Int", "isFieldFilter": false},
            ],
        }],
        "types": [
            {"kind": "Type", "type": "Object", "name": "Post", "originalName": "post", "interfaces": ["Document"], "fields": post_fields},
            {"kind": "InputObject", "name": "StringFilter", "isConstraintFilter": true, "fields": [{"fieldName": "eq", "type": "String"}]},
            {"kind": "InputObject", "name": "IDFilter", "isConstraintFilter": true, "fields": [{"fieldName": "eq", "type": "ID"}]},
            {"kind": "InputObject", "name": "PostFilter", "fields": [
                {"fieldName": "_id", "type": "IDFilter"},
                {"fieldName": "title", "type": "StringFilter"},
            ]},
        ],
    })
}

fn get_steps() -> Vec<Step> {
    let gql_get = || Http::get(Host::Project, EXEC);
    vec![
        gql_get()
            .query("query", "{allPost{_id,title}}")
            .note("baseline GET (v2023-08-01)"),
        Http::get(Host::Project, "/v2025-02-19/graphql/<dataset>/default")
            .query("query", "{allPost{_id,title}}")
            .note("baseline GET (v2025-02-19)"),
        gql_get()
            .query("query", "{allPost{_id}}")
            .query("query", "{allPost{title}}")
            .note("GET repeated query"),
        gql_get()
            .query("query", "query A{allPost{_id}} query B{allPost{title}}")
            .query("operationName", "A")
            .query("operationName", "B")
            .note("GET repeated operationName"),
        gql_get()
            .query("query", "{allPost{_id,title}}")
            .query("perspective", "published")
            .query("perspective", "drafts")
            .note("GET repeated perspective"),
        gql_get()
            .query(
                "query",
                "query($t:String){allPost(where:{title:{eq:$t}}){_id}}",
            )
            .query("variables", "{\"t\":\"published\"}")
            .query("variables", "{\"t\":\"other\"}")
            .note("GET repeated variables"),
        gql_get()
            .query("query", "{allPost{_id}}")
            .query("tag", "a")
            .query("tag", "b")
            .note("GET repeated tag"),
        gql_get()
            .query("query", "{allPost{_id}}")
            .query("unknownParam", "1")
            .note("GET unknown query param"),
    ]
}

fn post_steps() -> Vec<Step> {
    let gql_post = || {
        Http::post(
            Host::Project,
            EXEC,
            json!({"query": "{allPost{_id,title}}"}),
        )
    };
    vec![
        gql_post()
            .query("perspective", "published")
            .query("perspective", "drafts")
            .note("POST repeated perspective"),
        gql_post()
            .query("unknownParam", "1")
            .note("POST unknown query param"),
        gql_post()
            .query("query", "{allPost{_id}}")
            .note("POST query param in URL"),
    ]
}

/// Repeated and unknown URL query parameters on `GET` and `POST /graphql/<dataset>/<tag>`.
pub(in crate::oracle::probes) fn probes() -> Vec<Probe> {
    vec![url_params()]
}

fn url_params() -> Probe {
    let mut steps = vec![
        mutate(
            "v2025-02-19",
            json!({"mutations": [
                {"create": {"_id": "p1", "_type": "post", "title": "published"}},
                {"create": {"_id": "drafts.p1", "_type": "post", "title": "draft"}},
            ]}),
        )
        .note("setup: p1 and drafts.p1")
        .setup(),
        Http::put(
            Host::Project,
            DEPLOY,
            json!({"enablePlayground": false, "schema": minimal_graphql_spec()}),
        )
        .note("setup: deploy minimal gen3 GraphQL API")
        .setup(),
    ];
    steps.extend(get_steps());
    steps.extend(post_steps());
    steps.push(
        Http::delete(Host::Project, DEPLOY)
            .note("cleanup: undeploy GraphQL API")
            .teardown(),
    );
    Probe {
        name: "graphql-url-params",
        settles: "2026-12-18-graphql-url-parameters-once (repeated and unknown GraphQL URL parameters)",
        scratch: Scratch::Dataset,
        steps,
    }
}
