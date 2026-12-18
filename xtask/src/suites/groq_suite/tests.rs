//! Adapter tests against the small fixture suite in `xtask/tests/fixtures`.

use camino::Utf8PathBuf;
use semver::Version;

use super::entry::Suite as SuiteFile;
use super::{GroqSuite, fetch, run};
use crate::report::{CaseResult, Outcome};
use crate::suites::{Discovery, Filter, RunContext, Suite};
use crate::workspace;

/// The GROQ version the fixture runs are judged against.
const TARGET: Version = Version::new(1, 2, 0);

const FIXTURE_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");

/// A context whose vendor directory is `vendor`, in this workspace (so the
/// real pin applies).
fn context(vendor: &tempfile::TempDir) -> RunContext {
    RunContext {
        workspace_root: workspace::root().unwrap(),
        vendor_dir: Utf8PathBuf::from_path_buf(vendor.path().to_path_buf()).unwrap(),
        jobs: crate::suites::Jobs::available().unwrap(),
    }
}

/// Runs the tests of the checkout in `dir` that `filter` selects.
fn run_dir(
    dir: &camino::Utf8Path,
    filter: &Filter,
    target: &Version,
) -> anyhow::Result<Vec<CaseResult>> {
    let suite = SuiteFile::load(&dir.join(SuiteFile::FILE))?;
    let settings = run::Settings {
        target: target.clone(),
        jobs: crate::suites::Jobs::available()?,
        budget: crate::report::Stage::Conformance
            .case_budget()
            .expect("conformance has a case budget"),
    };
    Ok(run::run_suite(suite, dir, filter, &settings)?.results)
}

/// Copies the fixture suite into the pinned checkout directory of a
/// temporary vendor directory.
fn checkout() -> (tempfile::TempDir, Utf8PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let dir = context(&tmp).checkout("groq-suite").unwrap();
    std::fs::create_dir_all(&dir).unwrap();
    let suite = std::fs::read_to_string(format!("{FIXTURE_DIR}/groq-mini.ndjson")).unwrap();
    std::fs::write(
        dir.join("suite.ndjson"),
        suite.replace("{FIXTURE_DIR}", FIXTURE_DIR),
    )
    .unwrap();
    (tmp, dir)
}

fn result<'a>(results: &'a [CaseResult], id: &str) -> &'a CaseResult {
    results
        .iter()
        .find(|r| r.id.to_string() == format!("groq-suite:{id}"))
        .unwrap()
}

#[test]
fn discover_lists_every_test_once() {
    let (tmp, _dir) = checkout();
    let Discovery::Pinned(ids) = GroqSuite.discover(&context(&tmp)).unwrap() else {
        panic!("the GROQ suite discovers its cases from the checkout");
    };
    assert_eq!(ids.len(), 5);
    assert!(ids.iter().all(|id| id.suite().as_str() == "groq-suite"));
}

#[test]
fn legacy_tests_run_the_legacy_dialect_and_unknown_versions_skip() {
    let (_tmp, dir) = checkout();
    let results = run_dir(&dir, &Filter::all(), &TARGET).unwrap();
    // `1 < null` is `false` only in legacy GROQ (modern: `null`).
    assert!(
        matches!(result(&results, "t-legacy").outcome, Outcome::Pass),
        "{:?}",
        result(&results, "t-legacy").outcome
    );
    assert!(matches!(
        &result(&results, "t-future").outcome,
        Outcome::Skip { reason } if reason == "requires GROQ >=9.0"
    ));
    assert!(!matches!(
        result(&results, "t-modern").outcome,
        Outcome::Skip { .. }
    ));
}

#[test]
fn invalid_query_passes_only_when_parse_rejects_it() {
    let (_tmp, dir) = checkout();
    // `*[` is a syntax error, so the parser rejects it and the case passes.
    assert!(liberty_groq::parse("*[").is_err());
    let results = run_dir(&dir, &Filter::all(), &TARGET).unwrap();
    assert!(matches!(
        result(&results, "t-invalid").outcome,
        Outcome::Pass
    ));
    // A valid query passes only when `evaluate` produces the expected value:
    // `t-modern` needs fetched data this test has not downloaded, so it errors.
    assert!(
        !matches!(result(&results, "t-modern").outcome, Outcome::Pass),
        "t-modern must not pass without its dataset"
    );
}

#[test]
fn dataset_without_inline_documents_is_fetched() {
    let (_tmp, dir) = checkout();
    let before = run_dir(&dir, &Filter::all(), &TARGET).unwrap();
    let Outcome::Error { message } = &result(&before, "t-modern").outcome else {
        panic!("expected an infrastructure error");
    };
    assert!(
        message.contains("dataset external is not fetched"),
        "{message}"
    );

    assert_eq!(fetch::datasets(&dir).unwrap(), Vec::<String>::new());
    assert!(dir.join("datasets/external.json").is_file());

    let after = run_dir(&dir, &Filter::all(), &TARGET).unwrap();
    // The fixture expects ["x","y"], which only the fetched documents produce.
    assert!(
        matches!(result(&after, "t-modern").outcome, Outcome::Pass),
        "{:?}",
        result(&after, "t-modern").outcome
    );
}

#[test]
fn failed_dataset_download_is_a_warning_and_errors_its_tests_with_the_cause() {
    let (_tmp, dir) = checkout();
    let suite = std::fs::read_to_string(dir.join("suite.ndjson")).unwrap();
    let missing = format!("{FIXTURE_DIR}/does-not-exist.ndjson");
    let suite = suite.replace(&format!("{FIXTURE_DIR}/groq-mini-docs.ndjson"), &missing);
    std::fs::write(dir.join("suite.ndjson"), suite).unwrap();

    let warnings = fetch::datasets(&dir).unwrap();
    assert_eq!(warnings.len(), 1);
    assert!(
        warnings[0].starts_with("dataset external (file://"),
        "{warnings:?}"
    );
    assert!(warnings[0].contains("does-not-exist"), "{warnings:?}");
    assert!(dir.join("datasets/external.unavailable").is_file());

    let results = run_dir(&dir, &Filter::all(), &TARGET).unwrap();
    let Outcome::Error { message } = &result(&results, "t-modern").outcome else {
        panic!("expected an infrastructure error");
    };
    assert!(
        message.starts_with("dataset external unavailable: "),
        "{message}"
    );
    assert!(message.contains("does-not-exist"), "{message}");
}

#[test]
fn filter_selects_cases_by_id_or_name() {
    let (_tmp, dir) = checkout();
    let results = run_dir(
        &dir,
        &Filter::containing(Some("external ids".into())),
        &TARGET,
    )
    .unwrap();
    assert_eq!(results.len(), 1);
}

#[test]
fn result_carries_source_metadata() {
    let (_tmp, dir) = checkout();
    let results = run_dir(&dir, &Filter::all(), &TARGET).unwrap();
    let case = result(&results, "t-valid");
    assert_eq!(case.name, "function/count.yml / count");
    assert_eq!(case.input.as_deref(), Some("count(*)"));
    assert_eq!(case.hint_crate.as_deref(), Some("liberty-groq"));
}

/// Through the [`Suite`] contract, the run is judged against the pinned
/// `groq_version`; legacy cases run the legacy dialect.
#[test]
fn run_judges_against_the_pinned_groq_version() {
    let (tmp, _dir) = checkout();
    let ctx = context(&tmp);
    assert!(ctx.pin("groq-suite").unwrap().groq_version.is_some());
    let (_, run) = GroqSuite.discover_and_run(&ctx, &Filter::all()).unwrap();
    let results = run.results;
    assert!(matches!(
        result(&results, "t-legacy").outcome,
        Outcome::Pass
    ));
    let file = SuiteFile::load(&ctx.checkout("groq-suite").unwrap().join(SuiteFile::FILE)).unwrap();
    assert_eq!(results.len(), file.tests.len());
}
