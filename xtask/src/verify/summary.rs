//! What a run prints about each stage: its counts, its slowest cases and
//! every case that needs attention.

use std::io::Write as _;

use crate::report::{StageReport, slowest};

/// How many of a stage's slowest cases the printed summary names
/// (`timings.json` lists [`crate::report::SLOWEST`]).
const PRINTED_SLOWEST: usize = 5;

/// Prints the summary of `reports`, whose files are in `dir`.
pub(super) fn print_summary(reports: &[StageReport], dir: &camino::Utf8Path) -> anyhow::Result<()> {
    let mut out = std::io::stdout().lock();
    for r in reports {
        writeln!(
            out,
            "{}: {} passed, {} failed ({} expected), {} skipped; {} unexpected, {} unexpected passes, {} flaky",
            r.stage,
            r.passed,
            r.failed,
            r.expected,
            r.skipped,
            r.unexpected.len(),
            r.unexpected_passes.len(),
            r.flaky.len()
        )?;
        let slow: Vec<String> = slowest(&r.timings, PRINTED_SLOWEST)
            .iter()
            .map(|t| format!("{} ({} ms)", t.id, t.micros / 1000))
            .collect();
        if !slow.is_empty() {
            writeln!(out, "  slowest: {} (all: timings.json)", slow.join(", "))?;
        }
        print_cases(&mut out, r, dir)?;
        if r.no_results {
            writeln!(out, "  no results: the selected suites produced no cases")?;
        }
        if !r.ignored.is_empty() {
            writeln!(out, "  {} ignored test(s), not run here", r.ignored.len())?;
        }
        if !r.refused_hosts.is_empty() {
            writeln!(
                out,
                "  refused hosts (fails the stage: the suite tried to reach the real service): {}",
                r.refused_hosts.join(", ")
            )?;
        }
        for id in &r.stale_expectations {
            writeln!(out, "  warning: stale expectation (no such case): {id}")?;
        }
    }
    writeln!(out, "reports: {dir}/")?;
    Ok(())
}

/// The cases of `r` that need a look, one line each.
fn print_cases(
    out: &mut impl std::io::Write,
    r: &StageReport,
    dir: &camino::Utf8Path,
) -> std::io::Result<()> {
    for result in &r.unexpected {
        let summary = result.outcome.summary();
        writeln!(out, "  unexpected: {}: {summary}", result.id)?;
        if let Some(trace) = &result.trace {
            writeln!(out, "    {}", trace.line(dir))?;
        }
    }
    for id in &r.unexpected_passes {
        writeln!(
            out,
            "  unexpected pass: {id} (remove its expectation: --bless)"
        )?;
    }
    for result in &r.upstream_skips {
        let summary = result.outcome.summary();
        writeln!(
            out,
            "  skipped upstream: {}: {summary} (turn its entry into a skip: --bless)",
            result.id
        )?;
    }
    for id in &r.duplicates {
        writeln!(out, "  duplicate id: {id}")?;
    }
    for id in &r.flaky {
        writeln!(out, "  flaky: {id}")?;
    }
    for id in &r.blessed {
        writeln!(out, "  blessed (entry removed or now a skip): {id}")?;
    }
    Ok(())
}
