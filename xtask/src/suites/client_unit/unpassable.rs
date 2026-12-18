//! The recorded requests no correct server can answer as the test's canned
//! answer does, because the hosted API answers them otherwise, as an oracle
//! fixture recorded (`conformance/fixtures/oracle/<fixture>.json`). Placed
//! by the request's shape (method, host, path, query and API version), never
//! by test name.

use anyhow::Context as _;
use liberty_core::{ApiVersion, Perspective, Policy};

use super::record::fixture::{Body, Fixture, Target};

/// Oracle fixture recording the hosted 404 for `POST /v1/data/actions`.
const DOCUMENT_ACTIONS: &str = "document-actions";
/// Oracle fixture recording the hosted 404 for a patch of a missing document.
const PATCH_MISSING_DOCUMENT: &str = "patch-missing-document";
/// Oracle fixture recording the hosted 400 for global-host live events.
const LIVE_EVENTS_GLOBAL: &str = "live-events-global";
/// Oracle fixture recording the hosted 404 for `POST /v1/projects/{id}`.
const PROJECT_POST: &str = "project-post";
/// Oracle fixture recording the hosted 400 for pre-2025-02-19 perspective stacks.
const QUERY_PERSPECTIVE_LIST: &str = "query-perspective-list";

/// Every oracle fixture this table cites (checked on disk by unit test).
#[cfg(test)]
const FIXTURES: &[&str] = &[
    DOCUMENT_ACTIONS,
    LIVE_EVENTS_GLOBAL,
    PATCH_MISSING_DOCUMENT,
    PROJECT_POST,
    QUERY_PERSPECTIVE_LIST,
];

/// A hosted verdict: a `/data/<operation>` request at an API version
/// outside `policy` is refused by the hosted API, as oracle `fixture` shows.
/// `policy` is Liberty's own version range for the endpoint
/// (`liberty_core::Policy`), the one home of where it starts; the oracle
/// recorded the refusal only at the versions its probes sent (`v1`, and
/// `v2021-03-25` in `release-lifecycle`), so the range's start is Liberty's
/// fact, not the oracle's.
struct HostedRefusal {
    operation: &'static str,
    policy: Policy,
    fixture: &'static str,
}

/// Version-gated `/data/<operation>` refusals. `document-actions` recorded
/// `POST /v1/data/actions` as 404 `httpNotFound` for every body.
const REFUSALS: &[HostedRefusal] = &[HostedRefusal {
    operation: "actions",
    policy: Policy::ActionsEndpoint,
    fixture: DOCUMENT_ACTIONS,
}];

/// The oracle fixture showing the hosted API refuses `fixture`'s request,
/// if one does. A path whose version does not parse is an error: the
/// recording is broken, not the request passable.
pub(super) fn hosted_refusal(fixture: &Fixture) -> anyhow::Result<Option<&'static str>> {
    let mut parts = fixture.path.trim_start_matches('/').split('/');
    let Some(raw_version) = parts.next() else {
        return Ok(None);
    };
    let rest: Vec<&str> = parts.collect();
    if let Some(oracle) = path_shape_refusal(fixture, &rest) {
        let _: ApiVersion = raw_version
            .parse()
            .with_context(|| format!("{}: the API version of `{}`", fixture.id, fixture.path))?;
        return Ok(Some(oracle));
    }
    let Some(required) = version_gated_refusal(fixture, &rest) else {
        return Ok(None);
    };
    let version: ApiVersion = raw_version
        .parse()
        .with_context(|| format!("{}: the API version of `{}`", fixture.id, fixture.path))?;
    Ok((!required.0.applies(version)).then_some(required.1))
}

/// Refusals independent of the API version:
/// - `POST /v{v}/data/mutate/{dataset}` or
///   `POST /v{v}/projects/{p}/datasets/{dataset}/mutate` that patches a
///   document no earlier mutation of the same request creates, as the first
///   request of its test (an empty dataset): hosted answers 404
///   `documentNotFoundError` on both paths (`patch-missing-document`).
/// - `POST /v{v}/projects/{id}`: hosted Express answers 404 (`project-post`).
/// - `GET /v{v}/data/live/events/{dataset}` on the global host without
///   `x-sanity-project-id`: hosted answers 400 (`live-events-global`).
fn path_shape_refusal(fixture: &Fixture, rest: &[&str]) -> Option<&'static str> {
    if fixture.method == "POST" && matches!(rest, ["projects", _]) {
        return Some(PROJECT_POST);
    }
    if fixture.method == "POST"
        && fixture.ordinal == 0
        && matches!(
            rest,
            ["data", "mutate", _] | ["projects", _, "datasets", _, "mutate"]
        )
        && patches_missing_document(fixture)
    {
        return Some(PATCH_MISSING_DOCUMENT);
    }
    if fixture.method == "GET"
        && fixture.target == Target::Global
        && matches!(rest, ["data", "live", "events", _])
        && !fixture
            .headers
            .iter()
            .any(|(name, _)| name.eq_ignore_ascii_case("x-sanity-project-id"))
    {
        return Some(LIVE_EVENTS_GLOBAL);
    }
    None
}

/// Whether a JSON body of mutations patches, by id, a document that no
/// earlier mutation of the body creates. Run against an empty dataset the
/// transaction then fails at that patch, so nothing after it matters.
fn patches_missing_document(fixture: &Fixture) -> bool {
    let Some(Body::Json(body)) = &fixture.body else {
        return false;
    };
    let Some(mutations) = body.get("mutations").and_then(|m| m.as_array()) else {
        return false;
    };
    let mut created: Vec<&str> = Vec::new();
    for mutation in mutations {
        for kind in ["create", "createOrReplace", "createIfNotExists"] {
            if let Some(id) = mutation
                .pointer(&format!("/{kind}/_id"))
                .and_then(|i| i.as_str())
            {
                created.push(id);
            }
        }
        if let Some(id) = mutation.pointer("/patch/id").and_then(|i| i.as_str())
            && !created.contains(&id)
        {
            return true;
        }
    }
    false
}

/// Refusals gated by an API-version [`Policy`]:
/// - `/data/<operation>` listed in [`REFUSALS`].
/// - dataset query (`/{v}/data/query/{d}` or `/{v}/projects/{p}/datasets/{d}/query`)
///   carrying a perspective stack before [`Policy::PerspectiveStacks`]
///   (`query-perspective-list`).
fn version_gated_refusal(fixture: &Fixture, rest: &[&str]) -> Option<(Policy, &'static str)> {
    if let ["data", operation, ..] = rest
        && let Some(refusal) = REFUSALS.iter().find(|r| r.operation == *operation)
    {
        return Some((refusal.policy, refusal.fixture));
    }
    let is_dataset_query = matches!(
        rest,
        ["data", "query", _] | ["projects", _, "datasets", _, "query"]
    );
    if is_dataset_query && has_perspective_stack(&fixture.query) {
        return Some((Policy::PerspectiveStacks, QUERY_PERSPECTIVE_LIST));
    }
    None
}

fn has_perspective_stack(query: &[(String, String)]) -> bool {
    query.iter().any(|(name, value)| {
        name == "perspective" && matches!(value.parse::<Perspective>(), Ok(Perspective::Stack(_)))
    })
}

#[cfg(test)]
mod tests {
    use super::hosted_refusal;
    use crate::suites::client_unit::record::canned::Canned;
    use crate::suites::client_unit::record::fixture::{Body, Fixture, Target};

    fn fixture(method: &str, target: Target, path: &str) -> Fixture {
        Fixture {
            id: "client-unit:a::b#0".parse().unwrap(),
            file: "a".into(),
            test: "b".into(),
            ordinal: 0,
            method: method.into(),
            target,
            path: path.into(),
            raw_query: None,
            query: Vec::new(),
            headers: Vec::new(),
            body: None,
            canned: Canned::Unknown,
        }
    }

    #[test]
    fn actions_before_the_endpoint_cite_the_hosted_404() {
        let refused = |path: &str| hosted_refusal(&fixture("POST", Target::Global, path)).unwrap();
        assert_eq!(refused("/v1/data/actions/foo"), Some("document-actions"));
        assert_eq!(
            refused("/v2024-01-01/data/actions/foo"),
            Some("document-actions")
        );
        assert_eq!(refused("/v2025-02-19/data/actions/foo"), None);
        assert_eq!(refused("/v1/data/mutate/foo"), None);
    }

    #[test]
    fn post_project_cites_project_post() {
        assert_eq!(
            hosted_refusal(&fixture("POST", Target::Global, "/v1/projects/n1f7y")).unwrap(),
            Some("project-post")
        );
        assert_eq!(
            hosted_refusal(&fixture("GET", Target::Global, "/v1/projects/n1f7y")).unwrap(),
            None
        );
        assert_eq!(
            hosted_refusal(&fixture(
                "POST",
                Target::Global,
                "/v1/projects/p/datasets/d/mutate"
            ))
            .unwrap(),
            None
        );
    }

    #[test]
    fn query_perspective_stack_before_2025_02_19_cites_query_perspective_list() {
        let with_perspective = |path: &str, perspective: &str| {
            let mut f = fixture("GET", Target::Global, path);
            f.query.push(("perspective".into(), perspective.into()));
            hosted_refusal(&f).unwrap()
        };
        assert_eq!(
            with_perspective("/v1/projects/p/datasets/d/query", "foo,bar"),
            Some("query-perspective-list")
        );
        assert_eq!(
            with_perspective("/v2021-03-25/data/query/d", "foo,bar"),
            Some("query-perspective-list")
        );
        assert_eq!(
            with_perspective("/v2025-02-19/projects/p/datasets/d/query", "foo,bar"),
            None
        );
        assert_eq!(
            with_perspective("/v1/projects/p/datasets/d/query", "raw"),
            None
        );
    }

    #[test]
    fn global_live_events_without_project_cites_live_events_global() {
        let global = fixture("GET", Target::Global, "/vX/data/live/events/global");
        assert_eq!(hosted_refusal(&global).unwrap(), Some("live-events-global"));

        let mut with_header = global.clone();
        with_header
            .headers
            .push(("x-sanity-project-id".into(), "p1".into()));
        assert_eq!(hosted_refusal(&with_header).unwrap(), None);

        let project_host = fixture(
            "GET",
            Target::Project("p1".into()),
            "/vX/data/live/events/global",
        );
        assert_eq!(hosted_refusal(&project_host).unwrap(), None);
    }

    /// Oracle `patch-missing-document`: a lone patch of a missing document
    /// is the hosted 404 at every version.
    #[test]
    fn patch_of_a_missing_document_cites_patch_missing_document() {
        let mutate = |mutations: serde_json::Value, ordinal: u32| {
            let mut f = fixture("POST", Target::Project("p".into()), "/v1/data/mutate/foo");
            f.ordinal = ordinal;
            f.body = Some(Body::Json(serde_json::json!({ "mutations": mutations })));
            hosted_refusal(&f).unwrap()
        };
        let patch = serde_json::json!([{"patch": {"id": "abc123", "set": {"a": 1}}}]);
        assert_eq!(mutate(patch.clone(), 0), Some("patch-missing-document"));
        assert_eq!(mutate(patch, 1), None, "an earlier request may create it");
        let created = serde_json::json!([
            {"createIfNotExists": {"_id": "abc123", "_type": "t"}},
            {"patch": {"id": "abc123", "set": {"a": 1}}}
        ]);
        assert_eq!(mutate(created, 0), None);
        let second = serde_json::json!([
            {"createIfNotExists": {"_id": "123", "_type": "t"}},
            {"patch": {"id": "abc123", "set": {"a": 1}}}
        ]);
        assert_eq!(mutate(second, 0), Some("patch-missing-document"));
    }

    /// The same oracle recorded the resource path
    /// (`/projects/<p>/datasets/<d>/mutate`) at every version, a lone
    /// patch and a patch before a `createIfNotExists` alike.
    #[test]
    fn patch_of_a_missing_document_on_the_resource_path_cites_the_fixture() {
        let mutate = |path: &str, mutations: serde_json::Value| {
            let mut f = fixture("POST", Target::Global, path);
            f.body = Some(Body::Json(serde_json::json!({ "mutations": mutations })));
            hosted_refusal(&f).unwrap()
        };
        let patch = serde_json::json!([{"patch": {"id": "mooblah", "set": {"name": "tada"}}}]);
        let transaction = serde_json::json!([
            {"patch": {"id": "foo", "set": {"bar": 123}}},
            {"createIfNotExists": {"_id": "123", "_type": "baz"}}
        ]);
        for version in ["v1", "v2025-03-25", "vX"] {
            let path = format!("/{version}/projects/p/datasets/d/mutate");
            assert_eq!(mutate(&path, patch.clone()), Some("patch-missing-document"));
            assert_eq!(
                mutate(&path, transaction.clone()),
                Some("patch-missing-document")
            );
        }
        let created = serde_json::json!([{"create": {"_id": "a", "_type": "t"}}]);
        assert_eq!(mutate("/v1/projects/p/datasets/d/mutate", created), None);
    }

    #[test]
    fn every_refusal_cites_a_recorded_fixture() {
        let oracle = crate::workspace::root()
            .unwrap()
            .join(crate::oracle::fixture::DIR);
        for name in super::FIXTURES {
            let path = oracle.join(format!("{name}.json"));
            assert!(path.is_file(), "{path} is missing");
        }
    }

    #[test]
    fn an_unparsable_version_is_an_error() {
        assert!(
            hosted_refusal(&fixture("POST", Target::Global, "/vnope/data/actions/foo")).is_err()
        );
        assert!(hosted_refusal(&fixture("POST", Target::Global, "/vnope/projects/p1")).is_err());
    }
}
