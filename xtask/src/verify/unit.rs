//! The `unit` suite: the workspace's own tests via `cargo nextest run --profile
//! ci`, one case per test from its `JUnit` report. Retries are pinned to 0, so
//! no configuration can turn a failure into a flaky pass.

use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;
use std::time::{Duration, Instant};

use anyhow::Context as _;
use camino::{Utf8Path, Utf8PathBuf};
use serde::Deserialize;

use super::affected::Scope;
use super::cargo_step::{cargo, cargo_with_env, case, combined_output, failure, packages};
use super::junit;
use crate::report::{CaseTiming, Stage};
use crate::suites::{Discovery, Filter, GroqSuite, RunContext, Suite, SuiteRun};
use crate::workspace;

/// The suite id and the prefix of its case ids.
pub(super) const SUITE: &str = "unit";

/// The nextest profile the stage runs (`.config/nextest.toml` configures it
/// and its `JUnit` report).
const CI_PROFILE: &str = "ci";

/// The nextest configuration, relative to the workspace root.
const NEXTEST_CONFIG: &str = ".config/nextest.toml";

/// Which tests a run covers: every test of the selected packages (the
/// workspace, or the crates of `verify --affected`) under [`CI_PROFILE`],
/// ignoring any `default-filter` a profile sets, so configuration cannot
/// drop tests uncounted. Shared by the run and the ignored-test list.
const SELECTION: &[&str] = &["--profile", CI_PROFILE, "--ignore-default-filter"];

/// Part `N` of `M` of the workspace's tests, written `N/M`: every test is in
/// exactly one of the `M` parts, so CI can run them on `M` machines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shard {
    part: u32,
    of: u32,
}

impl FromStr for Shard {
    type Err = anyhow::Error;

    fn from_str(text: &str) -> anyhow::Result<Self> {
        text.split_once('/')
            .and_then(|(part, of)| Some((part.parse().ok()?, of.parse().ok()?)))
            .filter(|(part, of)| (1..=*of).contains(part))
            .map(|(part, of)| Self { part, of })
            .with_context(|| format!("`{text}` is not a shard such as `1/3`"))
    }
}

impl fmt::Display for Shard {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.part, self.of)
    }
}

/// `cargo nextest run`: every selected test once, never retried.
fn run_args(scope: Option<&Scope>) -> Vec<&str> {
    nextest_args("run", scope, &["--retries", "0"])
}

/// `cargo nextest list` as JSON, over the same selection as the run.
fn list_args(scope: Option<&Scope>) -> Vec<&str> {
    nextest_args("list", scope, &["-T", "json"])
}

/// `cargo nextest <command>` over [`SELECTION`] of `scope`'s packages, then
/// `options`.
fn nextest_args<'a>(
    command: &'a str,
    scope: Option<&'a Scope>,
    options: &[&'a str],
) -> Vec<&'a str> {
    let mut args = vec!["nextest", command];
    args.extend(packages(scope));
    args.extend(SELECTION);
    args.extend(options);
    args
}

pub(super) struct Unit {
    /// `verify --affected`: test only these crates.
    pub(super) scope: Option<Scope>,
    /// `verify --shard`: test only this part.
    pub(super) shard: Option<Shard>,
}

impl Unit {
    /// `args`, limited to the shard.
    fn sharded(&self, args: Vec<&str>) -> Vec<String> {
        let partition = self
            .shard
            .as_ref()
            .map(|s| format!("--partition=slice:{s}"));
        args.into_iter()
            .map(str::to_owned)
            .chain(partition)
            .collect()
    }
}

impl Suite for Unit {
    fn id(&self) -> &'static str {
        SUITE
    }

    fn stage(&self) -> Stage {
        Stage::Unit
    }

    /// One case per test, known once nextest has run.
    fn discover(&self, _ctx: &RunContext) -> anyhow::Result<Discovery> {
        Ok(Discovery::AtRun)
    }

    /// One case per test, plus a `unit:nextest` failure when the run failed
    /// without reporting a failing test (e.g. a build error). Ignored tests
    /// are listed in the report.
    fn discover_and_run(
        &self,
        ctx: &RunContext,
        _filter: &Filter,
    ) -> anyhow::Result<(Discovery, SuiteRun)> {
        let root = &ctx.workspace_root;
        let report = junit_report(root)?;
        if report.exists() {
            std::fs::remove_file(&report).with_context(|| format!("removing stale {report}"))?;
        }
        // Tests that create databases run against this checkout's own server:
        // `#[sqlx::test]` names databases after the test path, so a server
        // shared with another checkout loses databases mid-test.
        let database_url = crate::testdb::database_url(root)?;
        // The suite tests of `liberty-groq` read the pinned GROQ suite
        // checkout from these variables, and fail when it is missing.
        let suite = GroqSuite::test_env(ctx)?;
        // The blob store tests of `liberty-assets` run against the shared
        // dev RustFS (each in its own bucket): the stage cannot run without
        // it, and says so once instead of failing every S3 test.
        let devenv = crate::devenv::DevEnv::load()?;
        check_rustfs(&devenv.s3_endpoint())?;
        let s3 = devenv.s3_client_env();
        let mut env = vec![("DATABASE_URL", database_url.as_str())];
        env.extend(suite.iter().map(|(name, path)| (*name, path.as_str())));
        env.extend(s3.iter().map(|(name, value)| (*name, value.as_str())));
        let run = self.sharded(run_args(self.scope.as_ref()));
        let run: Vec<_> = run.iter().map(String::as_str).collect();
        let list = self.sharded(list_args(self.scope.as_ref()));
        let list: Vec<_> = list.iter().map(String::as_str).collect();
        let started = Instant::now();
        let output = cargo_with_env(root, &run, &env)?;
        let elapsed = started.elapsed();
        let (mut results, mut timings) = if report.exists() {
            let xml =
                std::fs::read_to_string(&report).with_context(|| format!("reading {report}"))?;
            // A custom Cargo target can sit outside the workspace. Keep
            // absolute host paths out of exported reports.
            junit::parse(&xml, report.strip_prefix(root).ok())
                .with_context(|| format!("parsing {report}"))?
        } else {
            (Vec::new(), Vec::new())
        };
        let reported_failure = results.iter().any(|r| !r.outcome.is_pass());
        if !output.status.success() && !reported_failure {
            let nextest = case(SUITE, "nextest", failure(combined_output(&output)));
            timings.push(CaseTiming::new(nextest.id.clone(), elapsed));
            results.push(nextest);
        }
        let run = SuiteRun {
            results,
            ignored: ignored_tests(root, &list)?,
            refused_hosts: Vec::new(),
            timings,
        };
        Ok((self.discover(ctx)?, run))
    }
}

/// One health request to the dev `RustFS` at `endpoint`.
fn check_rustfs(endpoint: &str) -> anyhow::Result<()> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(5)))
        .build()
        .into();
    agent
        .get(format!("{endpoint}/health"))
        .call()
        .map(drop)
        .map_err(|error| {
            anyhow::anyhow!(
                "the unit stage cannot run: RustFS not reachable at {endpoint} ({error}). \
                 Start it with `cargo xtask setup --services`"
            )
        })
}

/// Where nextest writes the [`CI_PROFILE`] report: `target/nextest/<profile>/`
/// plus the `junit.path` the profile sets in [`NEXTEST_CONFIG`].
fn junit_report(root: &Utf8Path) -> anyhow::Result<Utf8PathBuf> {
    let config = root.join(NEXTEST_CONFIG);
    let text = std::fs::read_to_string(&config).with_context(|| format!("reading {config}"))?;
    let file = junit_path(&text).with_context(|| format!("in {config}"))?;
    let target = workspace::metadata(root)?.target_directory;
    Ok(target.join("nextest").join(CI_PROFILE).join(file))
}

/// The `[profile.<CI_PROFILE>.junit] path` of a nextest configuration.
fn junit_path(config: &str) -> anyhow::Result<Utf8PathBuf> {
    #[derive(Deserialize)]
    struct Config {
        profile: BTreeMap<String, Profile>,
    }
    #[derive(Deserialize)]
    struct Profile {
        junit: Option<Junit>,
    }
    #[derive(Deserialize)]
    struct Junit {
        path: Utf8PathBuf,
    }
    let config: Config = toml::from_str(config).context("parsing the nextest configuration")?;
    config
        .profile
        .get(CI_PROFILE)
        .and_then(|profile| profile.junit.as_ref())
        .map(|junit| junit.path.clone())
        .with_context(|| format!("`[profile.{CI_PROFILE}.junit] path` is not set; the unit stage reads its results from that report"))
}

/// The `#[ignore]`d tests, from `cargo nextest list` over the run's selection.
fn ignored_tests(root: &Utf8Path, list: &[&str]) -> anyhow::Result<Vec<String>> {
    let output = cargo(root, list)?;
    anyhow::ensure!(
        output.status.success(),
        "cargo nextest list failed: {}",
        combined_output(&output)
    );
    ignored_in_list(&output.stdout).context("reading the JSON of cargo nextest list")
}

/// The part of `cargo nextest list -T json` the stage reads. Every field is
/// required: a format change is an error, never 0 ignored tests.
#[derive(Deserialize)]
struct TestList {
    #[serde(rename = "rust-suites")]
    rust_suites: BTreeMap<String, TestBinary>,
}

#[derive(Deserialize)]
struct TestBinary {
    testcases: BTreeMap<String, TestCase>,
}

#[derive(Deserialize)]
struct TestCase {
    ignored: bool,
}

/// `<binary>::<test>` of every ignored test in a `nextest list` JSON document.
fn ignored_in_list(json: &[u8]) -> anyhow::Result<Vec<String>> {
    let list: TestList = serde_json::from_slice(json)?;
    Ok(list
        .rust_suites
        .into_iter()
        .flat_map(|(binary, suite)| {
            suite
                .testcases
                .into_iter()
                .filter(|(_, test)| test.ignored)
                .map(move |(name, _)| format!("{binary}::{name}"))
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::{
        NEXTEST_CONFIG, SELECTION, Shard, Unit, ignored_in_list, junit_path, list_args, run_args,
    };

    #[test]
    fn a_shard_limits_both_the_run_and_the_list() {
        let shard = Some("2/3".parse::<Shard>().unwrap());
        let unit = Unit { scope: None, shard };
        for args in [run_args(None), list_args(None)] {
            let last = unit.sharded(args).pop().unwrap();
            assert_eq!(last, "--partition=slice:2/3");
        }
    }

    #[test]
    fn a_shard_outside_its_count_is_an_error() {
        for wrong in ["0/3", "4/3", "1/0", "1", "a/b", ""] {
            assert!(wrong.parse::<Shard>().is_err(), "{wrong}");
        }
    }

    #[test]
    fn nextest_runs_without_retries() {
        let run = run_args(None);
        let at = run.iter().position(|a| *a == "--retries").unwrap();
        assert_eq!(run[at + 1], "0");
    }

    #[test]
    fn run_and_list_share_a_selection_that_ignores_default_filters() {
        assert!(SELECTION.contains(&"--ignore-default-filter"));
        for args in [run_args(None), list_args(None)] {
            assert!(
                args.windows(SELECTION.len()).any(|w| w == SELECTION),
                "{args:?}"
            );
            assert!(args.contains(&"--workspace"), "{args:?}");
        }
    }

    #[test]
    fn ignored_tests_are_counted_from_the_list() {
        let list = serde_json::json!({"rust-suites": {"liberty-store": {"testcases": {
            "pg::tests::round_trip": {"ignored": true},
            "id::tests::parses": {"ignored": false},
        }}}});
        assert_eq!(
            ignored_in_list(list.to_string().as_bytes()).unwrap(),
            ["liberty-store::pg::tests::round_trip"]
        );
    }

    /// A list in another shape is an error, not "nothing ignored".
    #[test]
    fn a_list_of_another_shape_is_an_error() {
        for other in [
            serde_json::json!({}),
            serde_json::json!({"rust-suites": {"b": {"tests": {}}}}),
            serde_json::json!({"rust-suites": {"b": {"testcases": {"t": {}}}}}),
            serde_json::json!({"rust-suites": {"b": {"testcases": []}}}),
        ] {
            assert!(
                ignored_in_list(other.to_string().as_bytes()).is_err(),
                "{other}"
            );
        }
    }

    /// The report path comes from this checkout's nextest configuration.
    #[test]
    fn the_junit_path_is_read_from_the_nextest_config() {
        let root = camino::Utf8Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let text = std::fs::read_to_string(root.join(NEXTEST_CONFIG)).unwrap();
        assert_eq!(junit_path(&text).unwrap(), "junit.xml");
        assert!(junit_path("[profile.ci]\nfail-fast = false\n").is_err());
    }
}
