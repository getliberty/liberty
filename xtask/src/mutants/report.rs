//! The run's report: `<target>/verify/reports/mutants.json`, the surviving
//! mutants (and timeouts) per file with totals, and the summary printed
//! after a run.

use std::collections::BTreeMap;
use std::time::Duration;

use anyhow::Context as _;
use camino::{Utf8Path, Utf8PathBuf};
use serde::Serialize;

use super::baseline::{Judgement, Key};
use super::outcomes::{Mutant, Verdict};
use super::targets::TargetId;
use crate::tidy::ratchet::Breach;

/// The report's file name in the reports directory.
pub(crate) const FILE: &str = "mutants.json";

/// Which mutants a run tested.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Scope {
    /// Every mutant of the targets: entries may be judged stale.
    Full,
    /// Only the mutants on lines the diff changes (`--changed`).
    Changed,
}

/// How many mutants got each verdict.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub(crate) struct Totals {
    pub(crate) mutants: usize,
    pub(crate) caught: usize,
    pub(crate) survived: usize,
    pub(crate) timeout: usize,
    pub(crate) unviable: usize,
}

impl Totals {
    pub(crate) fn of(mutants: &[Mutant]) -> Self {
        let mut totals = Self {
            mutants: mutants.len(),
            ..Self::default()
        };
        for mutant in mutants {
            *match mutant.verdict {
                Verdict::Caught => &mut totals.caught,
                Verdict::Survived => &mut totals.survived,
                Verdict::Timeout => &mut totals.timeout,
                Verdict::Unviable => &mut totals.unviable,
            } += 1;
        }
        totals
    }
}

/// One file's survivors and timeouts.
#[derive(Debug, Default, Serialize)]
struct FileReport<'a> {
    survived: Vec<&'a Mutant>,
    timeout: Vec<&'a Mutant>,
}

#[derive(Debug, Serialize)]
struct Report<'a> {
    scope: Scope,
    targets: &'a [TargetId],
    seconds: u64,
    totals: Totals,
    /// Functions with more survivors than the baseline allows.
    new_survivors: Vec<String>,
    /// Functions with fewer: the baseline comes down with `--bless`.
    lowered: Vec<String>,
    files: BTreeMap<&'a str, FileReport<'a>>,
}

/// One line per breach: `<file> `<function>`: <found> survive, baseline allows <n>`.
pub(crate) fn describe(breach: &Breach<Key>) -> String {
    match breach {
        Breach::Over {
            key,
            found,
            allowed,
        } => format!("{key}: {found} survive, the baseline allows {allowed}"),
        Breach::Stale {
            key,
            found,
            allowed,
        } => format!("{key}: {found} survive, the baseline says {allowed}"),
    }
}

/// What one run found, for [`write`] and [`summary`].
pub(crate) struct Run<'a> {
    pub(crate) scope: Scope,
    pub(crate) targets: &'a [TargetId],
    pub(crate) took: Duration,
    pub(crate) mutants: &'a [Mutant],
    pub(crate) judgement: &'a Judgement,
}

/// Writes the report of `run` into `dir`, returning its path.
pub(crate) fn write(dir: &Utf8Path, run: &Run<'_>) -> anyhow::Result<Utf8PathBuf> {
    let mut files: BTreeMap<&str, FileReport<'_>> = BTreeMap::new();
    for mutant in run.mutants {
        let file = files.entry(mutant.file.as_str()).or_default();
        match mutant.verdict {
            Verdict::Survived => file.survived.push(mutant),
            Verdict::Timeout => file.timeout.push(mutant),
            Verdict::Caught | Verdict::Unviable => {}
        }
    }
    files.retain(|_, file| !file.survived.is_empty() || !file.timeout.is_empty());
    let report = Report {
        scope: run.scope,
        targets: run.targets,
        seconds: run.took.as_secs(),
        totals: Totals::of(run.mutants),
        new_survivors: run.judgement.new.iter().map(describe).collect(),
        lowered: run.judgement.lowered.iter().map(describe).collect(),
        files,
    };
    std::fs::create_dir_all(dir).with_context(|| format!("creating {dir}"))?;
    let path = dir.join(FILE);
    let json = serde_json::to_vec_pretty(&report).context("rendering the mutants report")?;
    crate::fs::replace_file(&path, &json)?;
    Ok(path)
}

/// The text printed after a run: totals, then every new survivor with its
/// lines, then the entries that came down.
pub(crate) fn summary(run: &Run<'_>) -> String {
    let t = Totals::of(run.mutants);
    let mut lines = vec![format!(
        "mutants: {} tested in {}s: {} caught, {} survived, {} timeout, {} unviable",
        t.mutants,
        run.took.as_secs(),
        t.caught,
        t.survived,
        t.timeout,
        t.unviable
    )];
    for breach in &run.judgement.new {
        lines.push(format!("new survivor: {}", describe(breach)));
        if let Breach::Over { key, .. } = breach {
            let of_key = |m: &&Mutant| {
                m.verdict == Verdict::Survived && m.file == key.file && m.function == key.function
            };
            let survivors = run.mutants.iter().filter(of_key);
            lines.extend(survivors.map(|m| format!("  {}", m.description)));
        }
    }
    let lowered = run.judgement.lowered.iter();
    lines.extend(lowered.map(|breach| format!("fewer survivors: {}", describe(breach))));
    lines.join("\n") + "\n"
}
