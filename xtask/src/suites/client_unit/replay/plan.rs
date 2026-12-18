//! The replay plan: the selected requests grouped by test, each test with a
//! fresh scratch project per project it names and a fresh scratch dataset
//! per dataset it names, and every request rewritten to them.
//!
//! A scratch name stands in for the recorded one wherever the request
//! carries it: the host, `/projects/<id>`, a dataset path segment,
//! `x-sanity-project-id`, and the `resourceId` (`<project>.<dataset>`) and
//! `organizationId` query parameters of a collaboration request on a dataset
//! (the organization becomes the one every scratch project is created in,
//! `DEFAULT_ORGANIZATION`, by `harness::seed`). Nothing else changes, so the
//! request keeps its
//! shape; the test's projects and datasets are its own (no state leaks
//! between tests) and always valid names (the mocked tests use ids like
//! `myProjectId`, which no real project has).

use std::collections::BTreeMap;

use anyhow::Context as _;
use liberty_core::{DatasetName, ProjectId};
use liberty_store::DEFAULT_ORGANIZATION;
use url::form_urlencoded;

use crate::harness::Catalog;
use crate::suites::client_unit::record::fixture::{Body, Fixture, Target};
use crate::suites::client_unit::route::{
    DatasetRef, Kind, Need, ORGANIZATION_ID, Place, RESOURCE_ID, Routed, project_segment, segments,
};

/// The header that names the project on the global host.
const PROJECT_HEADER: &str = "x-sanity-project-id";

/// One request, ready to send.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::suites::client_unit) struct Request {
    pub(in crate::suites::client_unit) fixture: Fixture,
    pub(in crate::suites::client_unit) kind: Kind,
    /// The scratch project the host names; `None` for the global host.
    pub(in crate::suites::client_unit) project: Option<ProjectId>,
    /// The path and query, rewritten.
    pub(in crate::suites::client_unit) path_and_query: String,
    pub(in crate::suites::client_unit) headers: Vec<(String, String)>,
    pub(in crate::suites::client_unit) body: Option<Vec<u8>>,
}

/// The requests of one test, in order.
pub(in crate::suites::client_unit) type Group = Vec<Request>;

/// What a replay runs.
#[derive(Debug, Default)]
pub(in crate::suites::client_unit) struct Plan {
    pub(in crate::suites::client_unit) groups: Vec<Group>,
    /// The scratch projects and the datasets to create before the run.
    pub(in crate::suites::client_unit) catalog: Catalog,
}

/// The scratch names of one test.
struct Scratch {
    group: usize,
    projects: BTreeMap<String, ProjectId>,
    datasets: BTreeMap<String, DatasetName>,
    /// Datasets the test uses before it creates any of them.
    existing: Vec<DatasetName>,
}

impl Scratch {
    fn project(&mut self, recorded: &str) -> anyhow::Result<ProjectId> {
        if let Some(id) = self.projects.get(recorded) {
            return Ok(id.clone());
        }
        let id: ProjectId = format!("cu{}p{}", self.group, self.projects.len())
            .parse()
            .context("a scratch project id")?;
        self.projects.insert(recorded.to_owned(), id.clone());
        Ok(id)
    }

    fn dataset(&mut self, recorded: &str, need: Need) -> anyhow::Result<DatasetName> {
        if let Some(name) = self.datasets.get(recorded) {
            return Ok(name.clone());
        }
        let name: DatasetName = format!("d{}", self.datasets.len())
            .parse()
            .context("a scratch dataset name")?;
        self.datasets.insert(recorded.to_owned(), name.clone());
        if need == Need::Existing {
            self.existing.push(name.clone());
        }
        Ok(name)
    }
}

/// Plans the replay of `fixtures` (each routed, sorted by id): one group per
/// test. Requests that are no endpoint ([`Routed::NotAnEndpoint`]) are left
/// out by the caller.
pub(in crate::suites::client_unit) fn plan(
    fixtures: Vec<(Fixture, Routed)>,
) -> anyhow::Result<Plan> {
    let mut tests: BTreeMap<(String, String), Vec<(Fixture, Routed)>> = BTreeMap::new();
    for (fixture, routed) in fixtures {
        tests
            .entry((fixture.file.clone(), fixture.test.clone()))
            .or_default()
            .push((fixture, routed));
    }
    let mut plan = Plan::default();
    for (group, (_, mut requests)) in tests.into_iter().enumerate() {
        requests.sort_by_key(|(fixture, _)| fixture.ordinal);
        let mut scratch = Scratch {
            group,
            projects: BTreeMap::new(),
            datasets: BTreeMap::new(),
            existing: Vec::new(),
        };
        let mut planned = Vec::with_capacity(requests.len());
        for (fixture, routed) in requests {
            let id = fixture.id.clone();
            planned.push(
                request(fixture, &routed, &mut scratch)
                    .with_context(|| format!("planning {id}"))?,
            );
        }
        for project in scratch.projects.into_values() {
            plan.catalog
                .entry(project)
                .or_default()
                .extend(scratch.existing.iter().cloned());
        }
        plan.groups.push(planned);
    }
    Ok(plan)
}

fn request(fixture: Fixture, routed: &Routed, scratch: &mut Scratch) -> anyhow::Result<Request> {
    // A request without a route is replayed as it is, judged as one that
    // changes state: the server's answer says whether it serves it.
    let (kind, dataset) = match routed {
        Routed::Route(route) => (route.kind, route.dataset.as_ref()),
        Routed::Unknown(_) | Routed::NotAnEndpoint => (Kind::Stateful, None),
    };
    let project = match &fixture.target {
        Target::Project(recorded) => Some(scratch.project(recorded)?),
        Target::Global => None,
    };
    let mut parts: Vec<String> = segments(&fixture.path)
        .into_iter()
        .map(str::to_owned)
        .collect();
    let borrowed: Vec<&str> = parts.iter().map(String::as_str).collect();
    let project_at = project_segment(&borrowed);
    if let Some(index) = project_at {
        let id = scratch.project(&parts[index])?;
        parts[index] = id.to_string();
    }
    let mut query = fixture.raw_query.clone();
    if let Some(dataset) = dataset {
        place_dataset(dataset, scratch, &mut parts, &mut query)?;
    }
    // `segments` is empty for a path without `/v<version>/`.
    let path = match fixture.path.trim_start_matches('/').split_once('/') {
        Some((version, _)) if !parts.is_empty() => format!("/{version}/{}", parts.join("/")),
        _ => fixture.path.clone(),
    };
    // The query as the client sent it, scratch names aside.
    let path_and_query = match &query {
        Some(query) => format!("{path}?{query}"),
        None => path,
    };
    let mut headers = Vec::with_capacity(fixture.headers.len());
    for (name, value) in &fixture.headers {
        let value = if name == PROJECT_HEADER {
            scratch.project(value)?.to_string()
        } else {
            value.clone()
        };
        headers.push((name.clone(), value));
    }
    let body = fixture.body.as_ref().map(body_bytes).transpose()?;
    Ok(Request {
        fixture,
        kind,
        project,
        path_and_query,
        headers,
        body,
    })
}

/// Puts the scratch name of `dataset` where the request names it: a path
/// segment of `parts`, or the collaboration `resourceId` (with its
/// `organizationId`) of the raw `query`.
fn place_dataset(
    dataset: &DatasetRef,
    scratch: &mut Scratch,
    parts: &mut [String],
    query: &mut Option<String>,
) -> anyhow::Result<()> {
    let name = scratch.dataset(&dataset.name, dataset.need)?;
    match &dataset.place {
        Place::Segment(index) => parts[*index] = name.to_string(),
        Place::ResourceId { project } => {
            let project = scratch.project(project)?;
            let values = [
                (RESOURCE_ID, format!("{project}.{name}")),
                (ORGANIZATION_ID, DEFAULT_ORGANIZATION.to_string()),
            ];
            *query = query.as_deref().map(|raw| with_values(raw, &values));
        }
    }
    Ok(())
}

/// The raw query `raw` with the value of each parameter `values` names
/// replaced (form-encoded); every other byte stays as the client sent it.
fn with_values(raw: &str, values: &[(&str, String)]) -> String {
    raw.split('&')
        .map(|pair| {
            let name = pair.split_once('=').map_or(pair, |(name, _)| name);
            match values.iter().find(|(wanted, _)| *wanted == name) {
                Some((_, value)) => {
                    let encoded: String =
                        form_urlencoded::byte_serialize(value.as_bytes()).collect();
                    format!("{name}={encoded}")
                }
                None => pair.to_owned(),
            }
        })
        .collect::<Vec<_>>()
        .join("&")
}

/// The bytes of a recorded body, as the client sent them.
fn body_bytes(body: &Body) -> anyhow::Result<Vec<u8>> {
    match body {
        Body::Json(value) => serde_json::to_vec(value).context("encoding a JSON body"),
        Body::Text(text) => Ok(text.clone().into_bytes()),
        Body::Base64(encoded) => {
            use base64::Engine as _;
            base64::engine::general_purpose::STANDARD
                .decode(encoded)
                .context("decoding a binary body")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::suites::client_unit::record::canned::Canned;
    use crate::suites::client_unit::record::fixture::Target;
    use crate::suites::client_unit::route::route;

    fn comment_create(target: Target, raw_query: &str) -> (Fixture, Routed) {
        let fixture = Fixture {
            id: "client-unit:a::b#0".parse().unwrap(),
            file: "a".into(),
            test: "b".into(),
            ordinal: 0,
            method: "POST".into(),
            target,
            path: "/v2026-07-18/collaboration/comments".into(),
            raw_query: Some(raw_query.into()),
            query: form_urlencoded::parse(raw_query.as_bytes())
                .into_owned()
                .collect(),
            headers: Vec::new(),
            body: None,
            canned: Canned::Unknown,
        };
        let routed = route(&fixture);
        (fixture, routed)
    }

    #[test]
    fn a_dataset_resource_and_its_organization_take_scratch_names() {
        let raw = "organizationId=org-123&resourceId=project-123.production\
                   &resourceType=dataset&clientVersion=7.0.0&tag=a%20b";
        let plan = plan(vec![
            comment_create(Target::Project("project-123".into()), raw),
            comment_create(Target::Global, raw),
        ])
        .unwrap();
        let organization = DEFAULT_ORGANIZATION.to_string();
        let [first, second] = &plan.groups[0][..] else {
            panic!("{:?}", plan.groups);
        };
        let expected = format!(
            "/v2026-07-18/collaboration/comments?organizationId={organization}\
             &resourceId=cu0p0.d0&resourceType=dataset&clientVersion=7.0.0&tag=a%20b"
        );
        assert_eq!(first.path_and_query, expected);
        assert_eq!(first.project, Some("cu0p0".parse().unwrap()));
        // The project the host does not name is the same scratch project.
        assert_eq!(second.path_and_query, expected);
        assert_eq!(
            plan.catalog,
            Catalog::from([("cu0p0".parse().unwrap(), ["d0".parse().unwrap()].into())])
        );
    }

    #[test]
    fn other_resources_are_sent_as_recorded() {
        let raw = "organizationId=org-123&resourceId=canvas-123&resourceType=canvas";
        let plan = plan(vec![comment_create(Target::Global, raw)]).unwrap();
        assert_eq!(
            plan.groups[0][0].path_and_query,
            format!("/v2026-07-18/collaboration/comments?{raw}")
        );
    }
}
