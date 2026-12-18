//! Which part of the API a recorded request addresses: its [`Feature`]
//! (for the milestone), whether the request changes state or opens a
//! stream (for the verdict), and the dataset it needs (created in the
//! test's scratch project before the test runs).

use serde_json::Value;

use super::milestone::Feature;
use super::record::fixture::{Body, Fixture};

/// How a request relates to server state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    /// A read (`GET`, `HEAD`, a `POST` query): it changes nothing, so a
    /// precondition failure is no excuse for an error.
    Stateless,
    /// A write: it can fail on state the test pretends exists, which the
    /// verdict accepts as a typed precondition failure.
    Stateful,
    /// A server-sent event stream: judged on its response head only.
    Stream,
}

/// A request's place in the API.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Route {
    pub(super) feature: Feature,
    pub(super) kind: Kind,
    /// The dataset the request names, if any.
    pub(super) dataset: Option<DatasetRef>,
}

/// A dataset named in a request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct DatasetRef {
    pub(super) place: Place,
    /// The name as sent.
    pub(super) name: String,
    pub(super) need: Need,
}

/// Where a request names its dataset.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Place {
    /// A path segment: its index in [`segments`].
    Segment(usize),
    /// The `resourceId=<project>.<dataset>` query parameter of a
    /// `/collaboration/…` request on a dataset, whose `organizationId`
    /// names the organization that owns `project`.
    ResourceId {
        /// The project as sent.
        project: String,
    },
}

/// The query parameter that names the kind of a collaboration request's resource.
const RESOURCE_TYPE: &str = "resourceType";
/// The query parameter that names a collaboration request's resource.
pub(super) const RESOURCE_ID: &str = "resourceId";
/// The query parameter that names the organization owning it.
pub(super) const ORGANIZATION_ID: &str = "organizationId";

/// Whether a request needs its dataset to exist.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Need {
    /// It reads or writes the dataset.
    Existing,
    /// It creates or deletes the dataset itself.
    Itself,
}

/// The index of the project id in [`segments`] (`/projects/<id>…`), if any.
pub(super) fn project_segment(segments: &[&str]) -> Option<usize> {
    (segments.first() == Some(&"projects") && segments.len() > 1).then_some(1)
}

/// The result of routing a request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Routed {
    Route(Route),
    /// A path no Sanity API serves: the client's own transport tests send
    /// to it (e.g. `POST /v1/stream-test`). Not a request to judge.
    NotAnEndpoint,
    /// No row of the table matches: an error when seeding expectations.
    Unknown(String),
}

/// The first path segment (after `/v<version>`) of each family, and its
/// feature. A first segment that is not here is [`Routed::Unknown`].
const FAMILIES: &[(&str, Family)] = &[
    ("data", Family::Data),
    ("projects", Family::Plain(Feature::Projects)),
    ("users", Family::Plain(Feature::Users)),
    ("datasets", Family::Datasets),
    ("ping", Family::Plain(Feature::Ping)),
    ("check", Family::Plain(Feature::CorsCheck)),
    ("assets", Family::Assets),
    ("agent", Family::Plain(Feature::AgentActions)),
    ("context", Family::Plain(Feature::AgentContext)),
    ("media-libraries", Family::Plain(Feature::MediaLibrary)),
    ("canvases", Family::Plain(Feature::Canvases)),
    ("dashboards", Family::Plain(Feature::Dashboards)),
    ("functions", Family::Plain(Feature::Functions)),
    ("collaboration", Family::Collaboration),
    ("stream-test", Family::NotAnEndpoint),
];

#[derive(Clone, Copy, Debug)]
enum Family {
    Plain(Feature),
    Data,
    Datasets,
    Assets,
    /// `/collaboration/…`: the feature of the `resourceType` it addresses.
    Collaboration,
    NotAnEndpoint,
}

/// Routes `fixture`.
pub(super) fn route(fixture: &Fixture) -> Routed {
    let segments = segments(&fixture.path);
    let Some((first, rest)) = segments.split_first() else {
        return Routed::Unknown(format!("unversioned path {}", fixture.path));
    };
    let Some(&(_, family)) = FAMILIES.iter().find(|(name, _)| name == first) else {
        return Routed::Unknown(format!("no row for /{first} ({})", fixture.path));
    };
    // `rest` starts at segment 1.
    let named = |index: usize, need| {
        rest.get(index - 1).map(|name| DatasetRef {
            place: Place::Segment(index),
            name: (*name).to_owned(),
            need,
        })
    };
    let read = !fixture.writes();
    let plain = |feature, dataset| {
        Routed::Route(Route {
            feature,
            kind: if read {
                Kind::Stateless
            } else {
                Kind::Stateful
            },
            dataset,
        })
    };
    match family {
        Family::NotAnEndpoint => Routed::NotAnEndpoint,
        Family::Data => data(fixture, rest),
        // `/datasets/<name>` creates or deletes it; deeper paths use it.
        Family::Datasets => {
            let need = if rest.len() > 1 {
                Need::Existing
            } else {
                Need::Itself
            };
            plain(Feature::Datasets, named(1, need))
        }
        Family::Assets => plain(Feature::Assets, named(2, Need::Existing)),
        Family::Collaboration => match collaboration_feature(&fixture.query) {
            Ok(feature) => plain(feature, resource_dataset(&fixture.query)),
            Err(why) => Routed::Unknown(format!("{why} ({})", fixture.path)),
        },
        // `/projects/<id>/datasets/<name>…`: the project's datasets, and the
        // resource path form of the data plane.
        Family::Plain(Feature::Projects) if rest.get(1) == Some(&"datasets") => match rest.get(3) {
            None => plain(Feature::Datasets, named(3, Need::Itself)),
            Some(&"settings") => plain(Feature::Datasets, named(3, Need::Existing)),
            Some(operation) => data_operation(fixture, operation, 3, rest[2]),
        },
        Family::Plain(feature) => plain(feature, None),
    }
}

/// The feature of a `/collaboration/…` request: comments on a dataset are
/// Comments v2; on a Canvas they need Canvas itself.
fn collaboration_feature(query: &[(String, String)]) -> Result<Feature, String> {
    match query_value(query, RESOURCE_TYPE) {
        Some("dataset") | None => Ok(Feature::Comments),
        Some("canvas") => Ok(Feature::Canvases),
        Some(other) => Err(format!("no feature for collaboration resourceType {other}")),
    }
}

/// The value of the decoded query parameter `wanted`, if sent.
fn query_value<'a>(query: &'a [(String, String)], wanted: &str) -> Option<&'a str> {
    query
        .iter()
        .find_map(|(name, value)| (name == wanted).then_some(value.as_str()))
}

/// The dataset a `/collaboration/…` request on a dataset names in its
/// `resourceId` (`<project>.<dataset>`); `None` for any other resource, or
/// a `resourceId` in no such shape (sent as it is, for the server to judge).
fn resource_dataset(query: &[(String, String)]) -> Option<DatasetRef> {
    if query_value(query, RESOURCE_TYPE) != Some("dataset") {
        return None;
    }
    let (project, dataset) = query_value(query, RESOURCE_ID)?.split_once('.')?;
    Some(DatasetRef {
        place: Place::ResourceId {
            project: project.to_owned(),
        },
        name: dataset.to_owned(),
        need: Need::Existing,
    })
}

/// The path's segments after `/v<version>`; empty for a path without one.
pub(super) fn segments(path: &str) -> Vec<&str> {
    let mut parts = path.trim_start_matches('/').split('/');
    match parts.next() {
        Some(version) if version.starts_with('v') && version.len() > 1 => parts.collect(),
        _ => Vec::new(),
    }
}

/// `/data/<operation>/<dataset>…` (`/data/live/events/<dataset>`).
fn data(fixture: &Fixture, rest: &[&str]) -> Routed {
    match rest {
        ["ping", ..] => Routed::Route(Route {
            feature: Feature::Ping,
            kind: Kind::Stateless,
            dataset: None,
        }),
        ["live", "events", dataset, ..] => data_operation(fixture, "live", 3, dataset),
        [operation, dataset, ..] => data_operation(fixture, operation, 2, dataset),
        _ => Routed::Unknown(format!("data path without a dataset: {}", fixture.path)),
    }
}

/// A data-plane `operation` on the dataset `name` at path segment `segment`.
fn data_operation(fixture: &Fixture, operation: &str, segment: usize, name: &str) -> Routed {
    let (feature, kind) = match operation {
        "query" => (Feature::Query, Kind::Stateless),
        "doc" => (Feature::Doc, Kind::Stateless),
        "mutate" => (Feature::Mutate, Kind::Stateful),
        "actions" => match actions_feature(fixture.body.as_ref()) {
            Ok(feature) => (feature, Kind::Stateful),
            Err(unknown) => return Routed::Unknown(unknown),
        },
        "listen" => (Feature::Listen, Kind::Stream),
        "live" => (Feature::Live, Kind::Stream),
        other => {
            return Routed::Unknown(format!("no row for data operation `{other}`"));
        }
    };
    Routed::Route(Route {
        feature,
        kind,
        dataset: Some(DatasetRef {
            place: Place::Segment(segment),
            name: name.to_owned(),
            need: Need::Existing,
        }),
    })
}

/// The action-type prefixes of `POST /data/actions`, most specific first.
const ACTIONS: &[(&str, Feature)] = &[
    ("sanity.action.document.version.", Feature::Versions),
    ("sanity.action.document.variant.", Feature::Variants),
    ("sanity.action.variant.", Feature::Variants),
    ("sanity.action.release.", Feature::Releases),
    ("sanity.action.document.", Feature::DocumentActions),
];

/// The feature of an actions body: that of its latest-milestone action.
fn actions_feature(body: Option<&Body>) -> Result<Feature, String> {
    let Some(Body::Json(value)) = body else {
        return Err("an actions request without a JSON body".to_owned());
    };
    let actions = value
        .get("actions")
        .and_then(Value::as_array)
        .ok_or_else(|| "an actions body without `actions`".to_owned())?;
    let mut features = Vec::new();
    for action in actions {
        let kind = action
            .get("actionType")
            .and_then(Value::as_str)
            .ok_or_else(|| "an action without `actionType`".to_owned())?;
        let feature = ACTIONS
            .iter()
            .find(|(prefix, _)| kind.starts_with(prefix))
            .map(|(_, feature)| *feature)
            .ok_or_else(|| format!("no row for action type `{kind}`"))?;
        features.push(feature);
    }
    features
        .into_iter()
        .max_by_key(|feature| (feature.milestone(), *feature))
        .ok_or_else(|| "an actions body with no action".to_owned())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::suites::client_unit::record::canned::Canned;
    use crate::suites::client_unit::record::fixture::Target;

    fn fixture(method: &str, path: &str, body: Option<Body>) -> Fixture {
        Fixture {
            id: "client-unit:a::b#0".parse().unwrap(),
            file: "a".into(),
            test: "b".into(),
            ordinal: 0,
            method: method.into(),
            target: Target::Global,
            path: path.into(),
            raw_query: None,
            query: Vec::new(),
            headers: Vec::new(),
            body,
            canned: Canned::Unknown,
        }
    }

    fn dataset(route: &Route) -> Option<(usize, &str, Need)> {
        route.dataset.as_ref().map(|d| match d.place {
            Place::Segment(index) => (index, d.name.as_str(), d.need),
            Place::ResourceId { .. } => panic!("not a path dataset: {d:?}"),
        })
    }

    fn routed(method: &str, path: &str) -> Route {
        match route(&fixture(method, path, None)) {
            Routed::Route(route) => route,
            other => panic!("{path}: {other:?}"),
        }
    }

    #[test]
    fn data_plane_paths_name_their_dataset() {
        let query = routed("GET", "/v1/data/query/foo");
        assert_eq!(
            (query.feature, query.kind),
            (Feature::Query, Kind::Stateless)
        );
        assert_eq!(dataset(&query), Some((2, "foo", Need::Existing)));
        let live = routed("GET", "/vX/data/live/events/prod");
        assert_eq!((live.feature, live.kind), (Feature::Live, Kind::Stream));
        assert_eq!(dataset(&live), Some((3, "prod", Need::Existing)));
        let resource = routed("POST", "/v1/projects/p/datasets/d/mutate");
        assert_eq!(
            (resource.feature, resource.kind),
            (Feature::Mutate, Kind::Stateful)
        );
        assert_eq!(dataset(&resource), Some((3, "d", Need::Existing)));
        assert_eq!(routed("GET", "/v1/data/doc/foo/a,b").feature, Feature::Doc);
        let asset = routed("POST", "/v1/assets/images/foo");
        assert_eq!(dataset(&asset), Some((2, "foo", Need::Existing)));
        let segments = segments("/v1/projects/p/datasets/d/mutate");
        assert_eq!(segments[3], "d");
        assert_eq!(project_segment(&segments), Some(1));
    }

    #[test]
    fn creating_a_dataset_does_not_need_it_first() {
        let create = routed("PUT", "/v1/datasets/bar");
        assert_eq!(dataset(&create), Some((1, "bar", Need::Itself)));
        let settings = routed("GET", "/v1/datasets/foo/settings/embeddings");
        assert_eq!(dataset(&settings), Some((1, "foo", Need::Existing)));
        assert_eq!(settings.kind, Kind::Stateless);
        let put = routed("PUT", "/v1/datasets/foo/settings/embeddings");
        assert_eq!(put.kind, Kind::Stateful);
        assert_eq!(routed("GET", "/v1/users/me").kind, Kind::Stateless);
        assert_eq!(routed("GET", "/v1/data/doc/foo/a").kind, Kind::Stateless);
        let list = routed("GET", "/v1/projects/p/datasets");
        assert_eq!(dataset(&list), None);
    }

    #[test]
    fn actions_take_the_feature_of_their_latest_action() {
        let body = |types: &[&str]| {
            let actions: Vec<_> = types.iter().map(|t| json!({"actionType": t})).collect();
            Some(Body::Json(json!({ "actions": actions })))
        };
        let feature =
            |types: &[&str]| match route(&fixture("POST", "/v1/data/actions/foo", body(types))) {
                Routed::Route(route) => route.feature,
                other => panic!("{other:?}"),
            };
        assert_eq!(
            feature(&["sanity.action.document.publish"]),
            Feature::DocumentActions
        );
        assert_eq!(
            feature(&[
                "sanity.action.document.edit",
                "sanity.action.document.version.create"
            ]),
            Feature::Versions
        );
        assert!(matches!(
            route(&fixture("POST", "/v1/data/actions/foo", body(&["sanity.action.new.thing"]))),
            Routed::Unknown(reason) if reason.contains("sanity.action.new.thing")
        ));
    }

    #[test]
    fn a_path_without_a_row_is_unknown_never_a_default() {
        assert!(matches!(
            route(&fixture("GET", "/v1/brand-new/x", None)),
            Routed::Unknown(_)
        ));
        assert!(matches!(
            route(&fixture("GET", "/signed", None)),
            Routed::Unknown(_)
        ));
        assert_eq!(
            route(&fixture("POST", "/v1/stream-test", None)),
            Routed::NotAnEndpoint
        );
        assert_eq!(
            routed("GET", "/v1/media-libraries/x/doc").feature,
            Feature::MediaLibrary
        );
    }

    #[test]
    fn collaboration_takes_the_feature_of_its_resource() {
        let with = |resource_type: Option<&str>| {
            let mut fixture = fixture("POST", "/v2026-07-18/collaboration/comments", None);
            if let Some(t) = resource_type {
                fixture.query = vec![("resourceType".to_owned(), t.to_owned())];
            }
            route(&fixture)
        };
        let feature = |routed: Routed| match routed {
            Routed::Route(route) => route.feature,
            other => panic!("{other:?}"),
        };
        assert_eq!(feature(with(Some("dataset"))), Feature::Comments);
        assert_eq!(feature(with(None)), Feature::Comments);
        assert_eq!(feature(with(Some("canvas"))), Feature::Canvases);
        assert!(matches!(with(Some("whiteboard")), Routed::Unknown(_)));
    }

    #[test]
    fn collaboration_on_a_dataset_names_it_in_the_resource_id() {
        let with = |resource_type: &str, resource_id: &str| {
            let mut fixture = fixture("POST", "/v2026-07-18/collaboration/comments", None);
            fixture.query = vec![
                (RESOURCE_TYPE.to_owned(), resource_type.to_owned()),
                (RESOURCE_ID.to_owned(), resource_id.to_owned()),
            ];
            match route(&fixture) {
                Routed::Route(route) => route.dataset,
                other => panic!("{other:?}"),
            }
        };
        assert_eq!(
            with("dataset", "project-123.production"),
            Some(DatasetRef {
                place: Place::ResourceId {
                    project: "project-123".to_owned()
                },
                name: "production".to_owned(),
                need: Need::Existing,
            })
        );
        assert_eq!(with("dataset", "no-dot"), None);
        assert_eq!(with("canvas", "canvas-123"), None);
    }
}
