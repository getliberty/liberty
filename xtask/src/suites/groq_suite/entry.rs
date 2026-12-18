//! The compiled suite file: one JSON object per line, a dataset or a test.

use std::collections::HashMap;

use anyhow::Context as _;
use camino::Utf8Path;
use liberty_groq::Params;
use serde::Deserialize;
use serde_json::Value;

use super::version::DeclaredVersion;
use crate::upstream::FileName;

/// One line of `suite.ndjson`.
#[derive(Debug, Deserialize)]
#[serde(tag = "_type", rename_all = "lowercase")]
pub(super) enum SuiteEntry {
    Dataset(Dataset),
    Test(Box<Test>),
}

/// Documents the tests query against.
#[derive(Debug, Deserialize)]
pub(super) struct Dataset {
    /// Also the file name of its cached download, so it is a plain file name.
    #[serde(rename = "_id")]
    pub id: FileName,
    /// Absent when the documents must be downloaded from `url`.
    pub documents: Option<Vec<Value>>,
    pub url: String,
}

/// A reference to a [`Dataset`] by id.
#[derive(Debug, Deserialize)]
pub(super) struct DatasetRef {
    #[serde(rename = "_ref")]
    pub id: String,
}

/// One query with its expected outcome.
#[derive(Debug, Deserialize)]
pub(super) struct Test {
    #[serde(rename = "_id")]
    pub id: String,
    pub name: String,
    pub filename: String,
    pub query: String,
    /// The expected value; `null` for tests that must fail to parse.
    pub result: Value,
    /// `false` when the query must be rejected with a parse error.
    pub valid: bool,
    pub params: Option<Params>,
    pub dataset: DatasetRef,
    /// The GROQ version requirement the test declares (`version`).
    #[serde(default)]
    pub version: DeclaredVersion,
}

impl Test {
    /// The display name: `<filename> / <name>`.
    pub(super) fn display_name(&self) -> String {
        format!("{} / {}", self.filename, self.name)
    }
}

/// A parsed suite file.
#[derive(Debug)]
pub(super) struct Suite {
    pub datasets: HashMap<String, Dataset>,
    pub tests: Vec<Test>,
}

impl Suite {
    /// Name of the suite file inside a checkout.
    pub(super) const FILE: &'static str = "suite.ndjson";

    /// Parses the suite file at `path`.
    pub(super) fn load(path: &Utf8Path) -> anyhow::Result<Self> {
        let text = std::fs::read_to_string(path).with_context(|| format!("reading {path}"))?;
        Self::parse(&text).with_context(|| format!("parsing {path}"))
    }

    fn parse(text: &str) -> anyhow::Result<Self> {
        let mut datasets = HashMap::new();
        let mut tests = Vec::new();
        for (index, line) in text.lines().enumerate().filter(|(_, l)| !l.is_empty()) {
            let entry: SuiteEntry =
                serde_json::from_str(line).with_context(|| format!("line {}", index + 1))?;
            match entry {
                SuiteEntry::Dataset(dataset) => {
                    datasets.insert(dataset.id.as_str().to_owned(), dataset);
                }
                SuiteEntry::Test(test) => tests.push(*test),
            }
        }
        Ok(Self { datasets, tests })
    }
}
