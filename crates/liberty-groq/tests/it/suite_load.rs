//! Loading the official GROQ test suite: its in-scope tests and their
//! datasets. Shared by the suite tests of this binary.
//!
//! `cargo xtask verify` points the tests at the pinned checkout with
//! [`SUITE_ENV`] and [`DATASETS_ENV`] (set by xtask's `GroqSuite::test_env`,
//! which owns the checkout layout); a missing suite or dataset then fails
//! the test. Without them (a plain `cargo nextest run`) the suite tests
//! skip with a note: run `cargo xtask verify --stage unit`.

use std::collections::HashMap;
use std::io::BufRead;
use std::path::PathBuf;

use liberty_groq::{GroqVersion, Params, ParseOptions, Value as GroqValue};
use serde_json::Value;

const SUITE_ENV: &str = "LIBERTY_GROQ_SUITE";
const DATASETS_ENV: &str = "LIBERTY_GROQ_SUITE_DATASETS";

/// One in-scope suite test.
pub(crate) struct SuiteTest {
    pub(crate) id: String,
    pub(crate) query: String,
    pub(crate) valid: bool,
    pub(crate) params: Params,
    /// The `_id` of the dataset the test runs on.
    pub(crate) dataset: Option<String>,
    /// The GROQ version the test is written in.
    pub(crate) version: GroqVersion,
}

impl SuiteTest {
    /// The parse options of the test's GROQ version.
    pub(crate) fn options(&self) -> ParseOptions {
        ParseOptions {
            version: self.version,
            ..ParseOptions::default()
        }
    }
}

/// The in-scope tests and the datasets they reference.
pub(crate) struct Suite {
    pub(crate) tests: Vec<SuiteTest>,
    /// Inline datasets by `_id`; datasets fetched by URL are not inline.
    pub(crate) inline: HashMap<String, Vec<Value>>,
    /// The fetched datasets (`<id>.json`, NDJSON), from [`DATASETS_ENV`].
    datasets: PathBuf,
}

/// The suite file and the datasets directory, when [`SUITE_ENV`] is set;
/// then both variables must be set and both paths must exist.
fn location() -> Option<(PathBuf, PathBuf)> {
    let suite = PathBuf::from(std::env::var_os(SUITE_ENV)?);
    let datasets = std::env::var_os(DATASETS_ENV).map_or_else(
        || panic!("{SUITE_ENV} is set but {DATASETS_ENV} is not"),
        PathBuf::from,
    );
    for path in [&suite, &datasets] {
        assert!(
            path.exists(),
            "{} is missing: fetch the pinned GROQ suite (`cargo xtask fetch`)",
            path.display()
        );
    }
    Some((suite, datasets))
}

/// In-scope tests: version absent or `>= 1.x` (GROQ 1.x), or `0.1` (legacy
/// GROQ, which old API versions are served). `None` (with a printed note) outside `xtask verify`.
#[expect(clippy::print_stderr, reason = "the skip note must reach the test log")]
pub(crate) fn load_suite() -> Option<Suite> {
    let Some((path, datasets)) = location() else {
        eprintln!(
            "note: {SUITE_ENV} is not set; skipping the GROQ suite (run `cargo xtask verify --stage unit`)"
        );
        return None;
    };
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|err| panic!("reading {}: {err}", path.display()));
    let mut tests = Vec::new();
    let mut inline = HashMap::new();
    for line in text.lines().filter(|line| !line.trim().is_empty()) {
        let entry: Value = serde_json::from_str(line).expect("suite line is JSON");
        if entry["_type"] == "dataset" {
            if let Some(Value::Array(documents)) = entry.get("documents") {
                let id = entry["_id"].as_str().expect("dataset has an _id");
                inline.insert(id.to_owned(), documents.clone());
            }
            continue;
        }
        if entry["_type"] != "test" {
            continue;
        }
        let version = match entry.get("version").and_then(Value::as_str) {
            None => GroqVersion::Modern,
            Some(version) if version.starts_with(">= 1.") => GroqVersion::Modern,
            Some("0.1") => GroqVersion::Legacy,
            Some(_) => continue,
        };
        tests.push(SuiteTest {
            id: entry["_id"].as_str().expect("test has an _id").to_owned(),
            query: entry["query"]
                .as_str()
                .expect("test has a query")
                .to_owned(),
            valid: entry["valid"].as_bool().unwrap_or(true),
            params: entry
                .get("params")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default(),
            dataset: entry["dataset"]["_ref"].as_str().map(str::to_owned),
            version,
        });
    }
    assert!(
        !tests.is_empty(),
        "{} has no in-scope tests",
        path.display()
    );
    Some(Suite {
        tests,
        inline,
        datasets,
    })
}

impl Suite {
    /// Every `stride`-th document of the fetched (not inline) dataset `id`.
    /// Panics when it was not fetched.
    pub(crate) fn fetched_sample(&self, id: &str, stride: usize) -> Vec<GroqValue> {
        let path = self.datasets.join(format!("{id}.json"));
        assert!(
            path.is_file(),
            "dataset {id} was not fetched ({} is missing): run `cargo xtask fetch`",
            path.display()
        );
        let file = std::fs::File::open(&path)
            .unwrap_or_else(|err| panic!("opening {}: {err}", path.display()));
        std::io::BufReader::new(file)
            .lines()
            .step_by(stride)
            .map(|line| {
                let line = line.unwrap_or_else(|err| panic!("reading {}: {err}", path.display()));
                let document: Value = serde_json::from_str(&line)
                    .unwrap_or_else(|err| panic!("{}: {err}", path.display()));
                GroqValue::from(document)
            })
            .collect()
    }
}
