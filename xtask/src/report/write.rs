//! The reports: `<target>/verify/reports/<stage>.json` plus `summary.json`,
//! the case durations in `timings.json` (see `timing`) and one `<case>.otlp.json` per failed case that
//! carries a trace (see `trace`).
//! Only that directory is replaced; suite artifacts live beside it in
//! `<target>/verify/artifacts/` and are never touched here.

use anyhow::Context as _;
use camino::{Utf8Path, Utf8PathBuf};
use serde::Serialize;

use super::{Stage, StageReport, StageTimings, SuiteId, TraceOutcome};

/// The reports directory under cargo's target directory.
pub fn reports_dir(target_dir: &Utf8Path) -> Utf8PathBuf {
    target_dir.join("verify").join("reports")
}

/// Where suites keep artifacts (traces, raw results) under cargo's target
/// directory; [`write_reports`] never touches it.
pub fn artifacts_dir(target_dir: &Utf8Path) -> Utf8PathBuf {
    target_dir.join("verify").join("artifacts")
}

/// One stage's line in `summary.json`.
#[derive(Debug, Serialize)]
struct StageSummary {
    stage: Stage,
    passed: usize,
    failed: usize,
    skipped: usize,
    expected: usize,
    flaky: usize,
    unexpected: usize,
    unexpected_passes: usize,
    duplicates: usize,
    stale_expectations: usize,
    blessed: usize,
    ignored: usize,
    refused_hosts: Vec<String>,
    no_results: bool,
}

/// What a run selected, so a partial run cannot pass for a full one.
#[derive(Clone, Debug, Default, Serialize)]
pub struct RunInfo {
    /// The stages selected, in run order.
    pub stages: Vec<Stage>,
    /// `--suite`, when only one suite ran.
    pub suite: Option<SuiteId>,
    /// `--filter`, when only some cases ran.
    pub filter: Option<String>,
    /// `--cases-from`, when only the cases listed in that file ran.
    pub cases_from: Option<Utf8PathBuf>,
    /// Unexpected case ids that prompted a `--failed` replay.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub replay: Option<std::collections::BTreeSet<super::CaseId>>,
    /// `--base`, the revision tidy compared the expectations against.
    pub base: Option<crate::tidy::GitRev>,
    /// Every selected stage ran, with every suite and every case.
    pub complete: bool,
}

#[derive(Debug, Serialize)]
struct Summary<'a> {
    failure: bool,
    run: &'a RunInfo,
    stages: Vec<StageSummary>,
}

/// Replaces `dir` with one `<stage>.json` per report plus `summary.json`
/// and `timings.json` (the stages that timed their cases).
pub fn write_reports(dir: &Utf8Path, run: &RunInfo, reports: &[StageReport]) -> anyhow::Result<()> {
    crate::fs::reset_dir(dir)?;
    for report in reports {
        write_json(&dir.join(format!("{}.json", report.stage)), report)?;
    }
    let summary = Summary {
        failure: reports.iter().any(StageReport::is_failure),
        run,
        stages: reports
            .iter()
            .map(|r| StageSummary {
                stage: r.stage,
                passed: r.passed,
                failed: r.failed,
                skipped: r.skipped,
                expected: r.expected,
                flaky: r.flaky.len(),
                unexpected: r.unexpected.len(),
                unexpected_passes: r.unexpected_passes.len(),
                duplicates: r.duplicates.len(),
                stale_expectations: r.stale_expectations.len(),
                blessed: r.blessed.len(),
                ignored: r.ignored.len(),
                refused_hosts: r.refused_hosts.clone(),
                no_results: r.no_results,
            })
            .collect(),
    };
    write_json(&dir.join("summary.json"), &summary)?;
    let timings: Vec<StageTimings<'_>> = reports
        .iter()
        .filter(|r| !r.timings.is_empty())
        .map(|r| StageTimings::new(r.stage, &r.timings))
        .collect();
    write_json(&dir.join("timings.json"), &timings)?;
    write_traces(dir, reports)
}

/// One `<case>.otlp.json` per failure that carries a trace.
fn write_traces(dir: &Utf8Path, reports: &[StageReport]) -> anyhow::Result<()> {
    for trace in reports
        .iter()
        .flat_map(|report| &report.failures)
        .filter_map(|result| match result.trace.as_ref() {
            Some(TraceOutcome::Captured(trace)) => Some(trace),
            Some(TraceOutcome::NoSpans { .. }) | None => None,
        })
    {
        write_json(&dir.join(&trace.file), &trace.otlp)?;
    }
    Ok(())
}

fn write_json(path: &Utf8Path, value: &impl Serialize) -> anyhow::Result<()> {
    let mut text = serde_json::to_string_pretty(value)?;
    text.push('\n');
    std::fs::write(path, text).with_context(|| format!("writing {path}"))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use camino::Utf8Path;
    use tempfile::TempDir;

    use super::{RunInfo, reports_dir, write_reports};
    use crate::report::{CaseId, CaseTiming, SLOWEST, Stage, StageReport, SuiteId};

    #[test]
    fn writing_reports_replaces_only_the_reports_directory() {
        let dir = TempDir::new().unwrap();
        let target = Utf8Path::from_path(dir.path()).unwrap();
        let artifact = super::artifacts_dir(target).join("e2e/trace.zip");
        std::fs::create_dir_all(artifact.parent().unwrap()).unwrap();
        std::fs::write(&artifact, "keep").unwrap();
        let reports = reports_dir(target);
        std::fs::create_dir_all(&reports).unwrap();
        std::fs::write(reports.join("perf.json"), "stale").unwrap();

        let run = RunInfo {
            stages: vec![Stage::Lint],
            filter: Some("fmt".into()),
            ..RunInfo::default()
        };
        let mut timed = StageReport::not_wired(Stage::Conformance);
        let id = CaseId::new(SuiteId::new("s"), "slow");
        timed.timings = vec![CaseTiming::new(id, std::time::Duration::from_millis(7))];
        write_reports(
            &reports,
            &run,
            &[StageReport::not_wired(Stage::Lint), timed],
        )
        .unwrap();
        assert!(artifact.exists());
        assert!(!reports.join("perf.json").exists());
        assert!(reports.join("lint.json").exists());
        let summary = std::fs::read_to_string(reports.join("summary.json")).unwrap();
        assert!(summary.contains("\"stage\": \"lint\""), "{summary}");
        let summary: serde_json::Value = serde_json::from_str(&summary).unwrap();
        assert_eq!(summary["run"]["complete"], false);
        assert_eq!(summary["run"]["filter"], "fmt");
        // Durations stay out of the stage reports and the summary.
        let stage = std::fs::read_to_string(reports.join("conformance.json")).unwrap();
        assert!(!stage.contains("micros") && !summary.to_string().contains("micros"));
        let timings = std::fs::read_to_string(reports.join("timings.json")).unwrap();
        let timings: serde_json::Value = serde_json::from_str(&timings).unwrap();
        assert_eq!(timings.as_array().unwrap().len(), 1, "{timings}");
        assert_eq!(timings[0]["stage"], "conformance");
        assert_eq!(timings[0]["slowest"][0]["id"], "s:slow");
        assert_eq!(timings[0]["slowest"][0]["micros"], 7000);
    }

    #[test]
    fn timings_json_summarises_every_timed_stage_in_order() {
        let dir = TempDir::new().unwrap();
        let reports = reports_dir(Utf8Path::from_path(dir.path()).unwrap());

        let mut lint = StageReport::not_wired(Stage::Lint);
        lint.timings = vec![
            CaseTiming::new(
                CaseId::new(SuiteId::new("lint"), "fmt"),
                Duration::from_millis(5),
            ),
            CaseTiming::new(
                CaseId::new(SuiteId::new("lint"), "clippy"),
                Duration::from_millis(20),
            ),
        ];

        let mut unit = StageReport::not_wired(Stage::Unit);
        // 25 cases: two tied slowest (`b`, `a`) to verify tie-break and `SLOWEST` cap.
        let mut unit_timings = vec![
            CaseTiming::new(
                CaseId::new(SuiteId::new("unit"), "b"),
                Duration::from_millis(50),
            ),
            CaseTiming::new(
                CaseId::new(SuiteId::new("unit"), "a"),
                Duration::from_millis(50),
            ),
        ];
        for i in 1..=23 {
            unit_timings.push(CaseTiming::new(
                CaseId::new(SuiteId::new("unit"), format!("c{i:02}")),
                Duration::from_millis(i),
            ));
        }
        unit.timings = unit_timings;

        let untimed = StageReport::not_wired(Stage::Conformance);

        let run = RunInfo {
            stages: vec![Stage::Lint, Stage::Unit, Stage::Conformance],
            ..RunInfo::default()
        };
        write_reports(&reports, &run, &[lint, unit, untimed]).unwrap();

        let text = std::fs::read_to_string(reports.join("timings.json")).unwrap();
        let timings: serde_json::Value = serde_json::from_str(&text).unwrap();
        let stages = timings.as_array().unwrap();
        assert_eq!(stages.len(), 2, "{timings}");

        assert_eq!(stages[0]["stage"], "lint");
        assert_eq!(stages[0]["total_micros"], 25_000);
        assert_eq!(stages[0]["slowest"][0]["id"], "lint:clippy");
        assert_eq!(stages[0]["slowest"][1]["id"], "lint:fmt");
        assert_eq!(stages[0]["cases"][0]["id"], "lint:fmt");
        assert_eq!(stages[0]["cases"][1]["id"], "lint:clippy");

        assert_eq!(stages[1]["stage"], "unit");
        let expected_total: u64 = (50 + 50 + (1..=23).sum::<u64>()) * 1_000;
        assert_eq!(stages[1]["total_micros"], expected_total);
        let slowest = stages[1]["slowest"].as_array().unwrap();
        assert_eq!(slowest.len(), SLOWEST);
        assert_eq!(slowest[0]["id"], "unit:a");
        assert_eq!(slowest[1]["id"], "unit:b");
        assert_eq!(slowest[2]["id"], "unit:c23");
        // `cases` preserves report order.
        let cases = stages[1]["cases"].as_array().unwrap();
        assert_eq!(cases.len(), 25);
        assert_eq!(cases[0]["id"], "unit:b");
        assert_eq!(cases[1]["id"], "unit:a");
        assert_eq!(cases[2]["id"], "unit:c01");
    }
}
