//! Reuse the last verification reports without treating expected failures as regressions.

use std::collections::BTreeSet;

use anyhow::Context as _;
use camino::Utf8Path;
use serde::Deserialize;

use super::ladder::Selection;
use super::selection::CaseSet;
use crate::report::{CaseId, Stage};
use crate::suites::{Filter, Suite};

#[derive(Deserialize)]
struct Summary {
    failure: bool,
    stages: Vec<Reported>,
}

#[derive(Deserialize)]
struct Reported {
    stage: Stage,
}

#[derive(Deserialize)]
struct Case {
    id: CaseId,
}

#[derive(Deserialize)]
struct Problems {
    stage: Stage,
    unexpected: Vec<Case>,
    unexpected_passes: Vec<CaseId>,
    upstream_skips: Vec<Case>,
    duplicates: Vec<CaseId>,
    refused_hosts: Vec<String>,
    no_results: bool,
}

fn read<T: serde::de::DeserializeOwned>(path: &Utf8Path) -> anyhow::Result<T> {
    let bytes = std::fs::read(path).with_context(|| format!("reading {path}; run verify first"))?;
    serde_json::from_slice(&bytes).with_context(|| format!("parsing {path}"))
}

/// Resolve all ids before starting any suite. Invalid or incomplete reports
/// must leave the previous evidence intact.
pub(super) fn selection(dir: &Utf8Path, runners: &[&dyn Suite]) -> anyhow::Result<Selection> {
    let path = dir.join("summary.json");
    let summary: Summary = read(&path)?;
    anyhow::ensure!(
        summary.failure,
        "the last verification run passed; nothing to replay"
    );
    let mut stages = BTreeSet::new();
    let mut only = BTreeSet::new();
    let mut ids = BTreeSet::new();
    for Reported { stage } in summary.stages {
        let report: Problems = read(&dir.join(format!("{stage}.json")))?;
        anyhow::ensure!(
            report.stage == stage
                && !report.no_results
                && report.refused_hosts.is_empty()
                && report.duplicates.is_empty(),
            "cannot isolate a stage-level problem; rerun verify --stage {stage}"
        );
        let cases = report
            .unexpected
            .into_iter()
            .chain(report.upstream_skips)
            .map(|c| c.id);
        for id in cases.chain(report.unexpected_passes) {
            anyhow::ensure!(
                !id.is_reserved()
                    && runners
                        .iter()
                        .any(|r| r.stage() == stage && r.id() == id.suite().as_str()),
                "cannot replay {id}; rerun verify --stage {stage}"
            );
            stages.insert(stage);
            only.insert(id.suite().clone());
            ids.insert(id);
        }
    }
    anyhow::ensure!(!ids.is_empty(), "no replayable cases in {path}");
    Ok(Selection {
        stages: stages.into_iter().collect(),
        suite: None,
        filter: Filter::all().with_cases(ids.iter().cloned()),
        cases: Some(CaseSet {
            replay: true,
            path,
            ids,
        }),
        only: Some(only),
        keep_going: true,
    })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use camino::Utf8Path;
    use tempfile::TempDir;

    use super::{Stage, selection};
    use crate::expectations::Expectations;
    use crate::report::{CaseResult, Outcome, RunInfo, evaluate, write_reports};
    use crate::verify::{ladder, own_suites};

    #[test]
    fn replay_uses_only_unexpected_ids_across_suites_and_stages() {
        let temp = TempDir::new().unwrap();
        let dir = Utf8Path::from_path(temp.path()).unwrap().join("reports");
        let own = own_suites(None, None, None);
        let suites = ladder(&own);
        let select = || selection(&dir, &suites);
        assert!(select().is_err());
        let report = |stage, id: &str| {
            let failure = Outcome::Error {
                message: "failed".into(),
            };
            let result = CaseResult::new(id.parse().unwrap(), "example", failure);
            evaluate(stage, &[result], &Expectations::default(), &BTreeSet::new())
        };
        let save = |reports: &[_]| write_reports(&dir, &RunInfo::default(), reports).unwrap();
        save(&[]);
        assert!(select().is_err());
        save(&[report(Stage::Unit, "unit:runner-error")]);
        assert!(select().is_err());
        save(&[report(Stage::Unit, "removed:test")]);
        assert!(select().is_err());
        let mut upstream = report(Stage::Conformance, "groq-suite:broken");
        upstream
            .unexpected_passes
            .push("image-url:fixed".parse().unwrap());
        upstream.failures.push(CaseResult::new(
            "image-url:known".parse().unwrap(),
            "known",
            Outcome::Error {
                message: "expected".into(),
            },
        ));
        save(&[report(Stage::Unit, "unit:test"), upstream]);
        let replay = select().unwrap();
        assert_eq!(replay.stages, [Stage::Unit, Stage::Conformance]);
        let run = super::super::ladder::run_info(replay, None, 2);
        assert!(!run.complete && run.cases_from.is_none());
        let ids: Vec<_> = run
            .replay
            .unwrap()
            .into_iter()
            .map(|id| id.to_string())
            .collect();
        assert_eq!(ids, ["groq-suite:broken", "image-url:fixed", "unit:test"]);
    }
}
