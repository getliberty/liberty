//! GROQ query parameters and errors: a perspective list of unknown names
//! (client-unit resource client `Perspective: foo,bar`) and the GROQ parse
//! error of an unterminated query (client-integration `fetch() rejects a
//! malformed query`), the content source map's paths (OQ-13) and when a
//! query answer carries `syncTags` (OQ-23).

use serde_json::json;

use super::super::steps::{VERSIONS, mutate};
use crate::oracle::probe::{Host, Http, Probe, Scratch, Step};

pub(in crate::oracle::probes) fn probes() -> Vec<Probe> {
    vec![
        perspective_list(),
        groq_parse_error(),
        live_events_global(),
        result_source_map(),
        sync_tags(),
    ]
}

/// A document with a keyed array, an unkeyed array and a nested object.
fn sourced_document() -> Step {
    mutate(
        "v2025-02-19",
        json!({"mutations": [{"create": {
            "_id": "s1", "_type": "post", "title": "T",
            "body": [{"_key": "k1", "_type": "block", "text": "a"}, {"_key": "k2", "_type": "block", "text": "b"}],
            "tags": ["x", "y"],
            "author": {"name": "N"},
        }}]}),
    )
    .note("setup: s1 with a keyed array, an unkeyed array and an object")
    .setup()
}

/// The paths of `resultSourceMap=withKeyArraySelector` against `true`.
fn result_source_map() -> Probe {
    let query = "*[_id == \"s1\"][0]{title, \"texts\": body[].text, \"second\": body[_key == \"k2\"][0].text, tags, \"name\": author.name}";
    let map = |version: &str, value: &str| {
        data_query(version, query)
            .query("resultSourceMap", value)
            .note(format!("resultSourceMap={value}, {version}"))
    };
    Probe {
        name: "result-source-map",
        settles: "OQ-13 (the path syntax of `resultSourceMap=withKeyArraySelector`)",
        scratch: Scratch::Dataset,
        steps: vec![
            sourced_document(),
            map("v2025-02-19", "withKeyArraySelector"),
            map("v2025-02-19", "true"),
            map("v2021-03-25", "withKeyArraySelector"),
        ],
    }
}

/// Whether a query answer carries `syncTags`, by API version and options
/// (their values are opaque and become placeholders).
fn sync_tags() -> Probe {
    let mut steps = vec![sourced_document()];
    steps.extend(
        VERSIONS
            .iter()
            .map(|v| data_query(v, "*[_id == \"s1\"]{title}").note(format!("a query, {v}"))),
    );
    steps.extend([
        data_query("v2025-02-19", "count(*)").note("a query that reads every document"),
        data_query("v2025-02-19", "1 + 1").note("a query that reads no document"),
        data_query("vX", "*[_id == \"s1\"]{title}")
            .query("perspective", "drafts")
            .note("the drafts perspective, vX"),
    ]);
    Probe {
        name: "sync-tags",
        settles: "OQ-23 (when a query answer carries `syncTags`; not their algorithm)",
        scratch: Scratch::Dataset,
        steps,
    }
}

/// The live events stream without a project host: what the client sends
/// with `useProjectHostname: false` (client-unit `.live.events() > uses
/// non-project hostname for /check/cors when useProjectHostname is false`).
fn live_events_global() -> Probe {
    let events =
        || Http::get(Host::Global, "/vX/data/live/events/global").accept("text/event-stream");
    Probe {
        name: "live-events-global",
        settles: "client-unit `.live.events() > uses non-project hostname … useProjectHostname is false`",
        scratch: Scratch::None,
        steps: vec![
            events()
                .anonymous()
                .note("no token, no project id (as the client sends it)"),
            events().note("with the token, for comparison"),
        ],
    }
}

/// The resource client's path: `/projects/<p>/datasets/<d>/query` on the
/// global host, with the client's `returnQuery=false`.
fn resource_query(version: &str, perspective: &str) -> Http {
    Http::get(
        Host::Global,
        &format!("/{version}/projects/<projectId>/datasets/<dataset>/query"),
    )
    .query("query", "*")
    .query("returnQuery", "false")
    .query("perspective", perspective)
}

fn data_query(version: &str, query: &str) -> Http {
    Http::get(Host::Project, &format!("/{version}/data/query/<dataset>")).query("query", query)
}

fn perspective_list() -> Probe {
    let mut steps: Vec<Step> = VERSIONS
        .iter()
        .map(|v| {
            resource_query(v, "foo,bar").note(format!("resource path, perspective foo,bar, {v}"))
        })
        .collect();
    steps.extend([
        resource_query("v2025-02-19", "foo").note("one unknown name"),
        resource_query("v2025-02-19", "drafts,foo").note("a known and an unknown name"),
        resource_query("v2025-02-19", "published,drafts").note("two known names"),
        resource_query("v2025-02-19", "rOracle,drafts").note("a missing release and drafts"),
        resource_query("v1", "previewDrafts").note("previewDrafts, v1"),
        data_query("v2025-02-19", "*")
            .query("perspective", "foo,bar")
            .note("data path, perspective foo,bar"),
    ]);
    Probe {
        name: "query-perspective-list",
        settles: "client-unit resource client `Perspective: foo,bar > fetch` (2)",
        scratch: Scratch::Dataset,
        steps,
    }
}

fn groq_parse_error() -> Probe {
    let mut steps: Vec<Step> = VERSIONS
        .iter()
        .map(|v| data_query(v, "*[_type == ").note(format!("the integration test's query, {v}")))
        .collect();
    steps.extend([
        data_query("v2025-02-19", "*[_typ").note("unterminated filter"),
        data_query("v2025-02-19", "*[_type == \"a\"]{").note("unterminated projection"),
        data_query("v2025-02-19", "*[_type == $missing]").note("an undefined parameter"),
        data_query("v2025-02-19", "nope(1)").note("an unknown function"),
        Http::post(
            Host::Project,
            "/v2025-02-19/data/query/<dataset>",
            json!({"query": "*[_type == "}),
        )
        .note("POST body"),
    ]);
    Probe {
        name: "groq-parse-error",
        settles: "client-integration `fetch() rejects a malformed query with the API error`; GROQ error bodies",
        scratch: Scratch::Dataset,
        steps,
    }
}
