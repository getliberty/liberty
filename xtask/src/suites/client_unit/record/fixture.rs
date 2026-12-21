//! The recorded requests as typed fixtures: one per request a mocked test
//! sent, with its case id, target host, path, query (as sent, and sorted
//! for display), the headers that matter, body and canned answer. A
//! request to a host that is neither an API host nor one of
//! [`FOREIGN_HOSTS`] is an error: a new one is a decision, never a default.

use std::collections::BTreeMap;

use anyhow::{Context as _, bail};
use camino::Utf8Path;
use serde::Deserialize;
use serde_json::Value;
use url::Url;

use super::SUITE_ID;
use super::canned::{Answer, Canned};
use super::twins::mark_contradicted;
use crate::report::{CaseId, SuiteId};

/// A request body as the mock recorded it.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "lowercase")]
pub(in crate::suites::client_unit) enum Body {
    /// A JSON body (`application/json`), parsed.
    Json(Value),
    Text(String),
    /// Binary bytes, base64.
    Base64(String),
}

/// The hosts that are not Liberty's but that mocked tests send to, each
/// with why: their requests are listed as ignored, not cases.
pub(in crate::suites::client_unit) const FOREIGN_HOSTS: &[(&str, &str)] = &[(
    "storage.example",
    "the signed upload URL of the agent-context file tests (object storage, not the API)",
)];

/// The host a request went to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::suites::client_unit) enum Target {
    /// `<project>.api.<…>` or `<project>.apicdn.<…>`: the recorded project
    /// id, as the client sent it.
    Project(String),
    /// `api.<…>` or `apicdn.<…>`.
    Global,
}

/// One recorded request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::suites::client_unit) struct Fixture {
    pub(in crate::suites::client_unit) id: CaseId,
    /// The test file, relative to the checkout.
    pub(in crate::suites::client_unit) file: String,
    /// The full test name (`describe > … > test`).
    pub(in crate::suites::client_unit) test: String,
    /// The request's place among its test's requests (the `#<n>` of the id).
    pub(in crate::suites::client_unit) ordinal: u32,
    pub(in crate::suites::client_unit) method: String,
    pub(in crate::suites::client_unit) target: Target,
    /// The path as sent (percent-encoded), with its `/v<version>` prefix.
    pub(in crate::suites::client_unit) path: String,
    /// The query string exactly as sent (no `?`); replayed as it is.
    pub(in crate::suites::client_unit) raw_query: Option<String>,
    /// The query pairs, decoded and sorted: the stable display of its shape.
    pub(in crate::suites::client_unit) query: Vec<(String, String)>,
    /// The headers that matter to the server ([`replayed_header`]).
    pub(in crate::suites::client_unit) headers: Vec<(String, String)>,
    pub(in crate::suites::client_unit) body: Option<Body>,
    pub(in crate::suites::client_unit) canned: Canned,
}

impl Fixture {
    /// Whether the request may change server state: any method but `GET`
    /// and `HEAD`. The one definition of a write for the client suites.
    pub(in crate::suites::client_unit) fn writes(&self) -> bool {
        !matches!(self.method.as_str(), "GET" | "HEAD")
    }
}

/// A recorded request that is not one to Liberty: its host is no Sanity
/// API host (e.g. a signed upload URL of a storage service).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::suites::client_unit) struct Foreign {
    pub(in crate::suites::client_unit) file: String,
    pub(in crate::suites::client_unit) test: String,
    pub(in crate::suites::client_unit) url: String,
    /// Why requests to its host are not judged ([`FOREIGN_HOSTS`]).
    pub(in crate::suites::client_unit) why: &'static str,
}

/// The recording, read.
#[derive(Debug, Default)]
pub(in crate::suites::client_unit) struct Recording {
    /// Sorted by id.
    pub(in crate::suites::client_unit) fixtures: Vec<Fixture>,
    pub(in crate::suites::client_unit) foreign: Vec<Foreign>,
}

/// One line of the recorder's NDJSON (`recorder.rs`).
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Line {
    file: String,
    test: String,
    run: u32,
    ordinal: u32,
    method: String,
    url: String,
    headers: BTreeMap<String, String>,
    body: Option<Body>,
    answer: Option<Answer>,
}

/// Whether a recorded header is replayed: the ones the server reads.
/// `authorization` is not: every replayed request carries the dev token
/// instead (`replay.rs`); `user-agent` and test-only headers say nothing
/// about the request's shape.
pub(in crate::suites::client_unit) fn replayed_header(name: &str) -> bool {
    matches!(
        name,
        "accept" | "content-type" | "last-event-id" | "idempotency-key"
    ) || name.starts_with("x-sanity-")
}

/// Reads the recording at `path` of the checkout at `checkout`. Two tests of
/// one file with the same name are one case group: their requests are
/// numbered on (`#<n>` stays unique, in run order).
pub(in crate::suites::client_unit) fn read(
    path: &Utf8Path,
    checkout: &Utf8Path,
) -> anyhow::Result<Recording> {
    let lines = parse_lines(path)?;
    let prefixes = checkout_prefixes(checkout)?;
    let mut recording = Recording::default();
    let mut numbered: BTreeMap<(String, String), u32> = BTreeMap::new();
    for line in lines {
        let file = relative_test_file(&line.file, &prefixes, checkout)?;
        let url = Url::parse(&line.url)
            .with_context(|| format!("{file} > {}: bad URL {}", line.test, line.url))?;
        let Some(target) = target(&url) else {
            let host = url.host_str().unwrap_or("(no host)");
            let Some(&(_, why)) = FOREIGN_HOSTS.iter().find(|(known, _)| *known == host) else {
                bail!(
                    "{file} > {}: request to {host}, which is neither an API host nor a known \
                     foreign host; judge it, then add it to FOREIGN_HOSTS in {} with the reason",
                    line.test,
                    file!()
                );
            };
            recording.foreign.push(Foreign {
                file,
                test: line.test,
                url: line.url,
                why,
            });
            continue;
        };
        let next = numbered
            .entry((file.clone(), line.test.clone()))
            .or_insert(0);
        let n = *next;
        *next += 1;
        recording
            .fixtures
            .push(build_fixture(file, line, n, target, &url));
    }
    anyhow::ensure!(
        !recording.fixtures.is_empty(),
        "{path} holds no request to a Sanity API host; is the recording complete?"
    );
    recording.fixtures.sort_by(|a, b| a.id.cmp(&b.id));
    mark_contradicted(&mut recording.fixtures);
    if let Some(pair) = recording.fixtures.windows(2).find(|p| p[0].id == p[1].id) {
        bail!("two recorded requests share the case id `{}`", pair[0].id);
    }
    Ok(recording)
}

fn build_fixture(file: String, line: Line, ordinal: u32, target: Target, url: &Url) -> Fixture {
    Fixture {
        id: CaseId::new(
            SuiteId::new(SUITE_ID),
            format!("{file}::{}#{ordinal}", line.test),
        ),
        file,
        test: line.test,
        ordinal,
        method: line.method.to_ascii_uppercase(),
        target,
        path: url.path().to_owned(),
        raw_query: url.query().map(str::to_owned),
        query: sorted_query(url),
        headers: line
            .headers
            .into_iter()
            .filter(|(name, _)| replayed_header(name))
            .collect(),
        body: line.body,
        canned: Canned::from_answer(line.answer.as_ref()),
    }
}

fn parse_lines(path: &Utf8Path) -> anyhow::Result<Vec<Line>> {
    let text = std::fs::read_to_string(path).with_context(|| format!("reading {path}"))?;
    let mut lines = Vec::new();
    for (number, line) in text.lines().enumerate() {
        let line: Line = serde_json::from_str(line)
            .with_context(|| format!("{path}:{}: not a recorder line", number + 1))?;
        lines.push(line);
    }
    lines.sort_by(|a, b| {
        (&a.file, &a.test, a.run, a.ordinal).cmp(&(&b.file, &b.test, b.run, b.ordinal))
    });
    Ok(lines)
}

fn checkout_prefixes(checkout: &Utf8Path) -> anyhow::Result<(String, String)> {
    let canonical = checkout
        .canonicalize_utf8()
        .with_context(|| format!("resolving {checkout}"))?;
    Ok((format!("{checkout}/"), format!("{canonical}/")))
}

fn relative_test_file(
    file: &str,
    (raw, canonical): &(String, String),
    checkout: &Utf8Path,
) -> anyhow::Result<String> {
    // Named by its revision, a checkout holds the same tests wherever the
    // repository was when they were recorded.
    let moved = || {
        let (_, inside) = file.split_once(&format!("/{}/", checkout.file_name()?))?;
        Some(inside)
    };
    file.strip_prefix(raw)
        .or_else(|| file.strip_prefix(canonical))
        .or_else(moved)
        .with_context(|| format!("test file {file} is outside {checkout}"))
        .map(str::to_owned)
}

/// The API host a URL names, or `None` for any other host.
pub(in crate::suites::client_unit) fn target(url: &Url) -> Option<Target> {
    let host = url.host_str()?;
    let labels: Vec<&str> = host.split('.').collect();
    let is_api = |label: &str| matches!(label, "api" | "apicdn");
    match labels.as_slice() {
        [first, _, ..] if is_api(first) => Some(Target::Global),
        [project, second, _, ..] if is_api(second) => Some(Target::Project((*project).to_owned())),
        _ => None,
    }
}

fn sorted_query(url: &Url) -> Vec<(String, String)> {
    let mut pairs: Vec<(String, String)> = url
        .query_pairs()
        .map(|(key, value)| (key.into_owned(), value.into_owned()))
        .collect();
    pairs.sort();
    pairs
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::suites::client_unit::record::canned::CannedBody;

    fn url(text: &str) -> Url {
        Url::parse(text).unwrap()
    }

    #[test]
    fn hosts_are_project_global_or_foreign() {
        assert_eq!(
            target(&url("https://bf1942.api.sanity.url/v1/ping")),
            Some(Target::Project("bf1942".into()))
        );
        assert_eq!(
            target(&url("https://abc123.apicdn.sanity.io/v1/data/query/x")),
            Some(Target::Project("abc123".into()))
        );
        assert_eq!(
            target(&url("https://api.sanity.io/v1/users/me")),
            Some(Target::Global)
        );
        assert_eq!(target(&url("https://storage.example/signed")), None);
        assert_eq!(target(&url("http://localhost:3000/x")), None);
    }

    #[test]
    fn the_query_is_decoded_and_sorted() {
        let pairs = sorted_query(&url("https://api.x.y/v1/q?b=2&a=%24x+1&a=0"));
        assert_eq!(
            pairs,
            [
                ("a".to_owned(), "$x 1".to_owned()),
                ("a".to_owned(), "0".to_owned()),
                ("b".to_owned(), "2".to_owned())
            ]
        );
    }

    #[test]
    fn duplicate_test_names_number_on_and_foreign_hosts_are_set_aside() {
        let dir = tempfile::tempdir().unwrap();
        let root = Utf8Path::from_path(dir.path()).unwrap();
        let line = |run: u32, ordinal: u32, url: &str| {
            format!(
                r#"{{"file":"{root}/test/a.test.ts","test":"t","run":{run},"ordinal":{ordinal},"method":"get","url":"{url}","headers":{{"user-agent":"x","accept":"y"}},"body":null,"answer":{{"status":200,"error":null,"body":null,"streamed":false}}}}"#
            )
        };
        let path = root.join("r.ndjson");
        let text = [
            line(2, 0, "https://p1.api.x.y/v1/ping"),
            line(1, 0, "https://p1.api.x.y/v1/users/me"),
            line(1, 1, "https://storage.example/signed"),
        ]
        .join("\n");
        std::fs::write(&path, text).unwrap();
        let recording = read(&path, root).unwrap();
        let ids: Vec<String> = recording
            .fixtures
            .iter()
            .map(|f| f.id.to_string())
            .collect();
        assert_eq!(
            ids,
            [
                "client-unit:test/a.test.ts::t#0",
                "client-unit:test/a.test.ts::t#1"
            ]
        );
        assert_eq!(recording.fixtures[0].path, "/v1/users/me");
        assert_eq!(recording.fixtures[0].method, "GET");
        assert_eq!(
            recording.fixtures[0].headers,
            [("accept".to_owned(), "y".to_owned())]
        );
        assert_eq!(
            recording.fixtures[0].canned,
            Canned::Status {
                status: 200,
                body: CannedBody::Empty
            }
        );
        assert_eq!(recording.foreign.len(), 1);
        let other = root.join("other.ndjson");
        std::fs::write(&other, line(1, 0, "https://cdn.elsewhere.test/x")).unwrap();
        let error = read(&other, root).unwrap_err().to_string();
        assert!(error.contains("cdn.elsewhere.test"), "{error}");
    }

    #[test]
    fn reads_a_recording_made_before_the_checkout_moved() {
        let dir = tempfile::tempdir().unwrap();
        let root = Utf8Path::from_path(dir.path()).unwrap().join("5829");
        std::fs::create_dir(&root).unwrap();
        let read_file = |file: &str| {
            let path = root.join("r.ndjson");
            let line = format!(
                r#"{{"file":"{file}","test":"t","run":1,"ordinal":0,"method":"get","url":"https://p1.api.x.y/v1/ping","headers":{{}},"body":null,"answer":null}}"#
            );
            std::fs::write(&path, line).unwrap();
            read(&path, &root).map(|recording| recording.fixtures[0].file.clone())
        };
        let moved = read_file("/old/place/vendor/client-unit/5829/test/a.test.ts");
        assert_eq!(moved.unwrap(), "test/a.test.ts");
        // Another revision's checkout is another suite.
        assert!(read_file("/old/place/vendor/client-unit/1111/test/a.test.ts").is_err());
    }

    #[test]
    fn reads_recording_through_symlinked_checkout() {
        let dir = tempfile::tempdir().unwrap();
        let real = Utf8Path::from_path(dir.path()).unwrap().join("real");
        std::fs::create_dir(&real).unwrap();
        let canonical = real.canonicalize_utf8().unwrap();
        let link = Utf8Path::from_path(dir.path()).unwrap().join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let path = real.join("r.ndjson");
        let line = format!(
            r#"{{"file":"{canonical}/test/a.test.ts","test":"t","run":1,"ordinal":0,"method":"get","url":"https://p1.api.x.y/v1/ping","headers":{{"accept":"application/json"}},"body":null,"answer":{{"status":200,"error":null,"body":null,"streamed":false}}}}"#
        );
        std::fs::write(&path, line).unwrap();
        let recording = read(&path, &link).unwrap();
        assert_eq!(recording.fixtures.len(), 1);
        assert_eq!(recording.fixtures[0].file, "test/a.test.ts");
    }
}
