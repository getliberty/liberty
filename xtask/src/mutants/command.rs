//! `cargo xtask mutants`: its arguments, which targets a run covers, and
//! the verdict against the baseline.

use std::io::Write as _;
use std::num::NonZeroUsize;
use std::time::Instant;

use camino::{Utf8Path, Utf8PathBuf};

use super::baseline::{self, Baseline, Judgement, Key, Tally};
use super::diff;
use super::invoke::{self, Invocation, Read};
use super::outcomes::Mutant;
use super::report::{self, Run, Scope};
use super::targets::{self, Target, TargetId, owner};
use crate::suites::Jobs;
use crate::tidy::GitRev;
use crate::verify::slots;
use crate::{setup, workspace};

/// Arguments of `cargo xtask mutants`.
#[derive(Debug, clap::Args)]
pub struct Args {
    /// Mutate only this target (repeatable; default: every target).
    #[arg(long = "module", value_enum)]
    modules: Vec<TargetId>,
    /// Mutate only the lines this branch changes (cargo-mutants `--in-diff`),
    /// against the merge-base with its integration upstream.
    #[arg(long)]
    changed: bool,
    /// The base revision of `--changed`.
    #[arg(long, requires = "changed")]
    base: Option<GitRev>,
    /// Mutants built and tested at once (default 1: one already uses every
    /// core, and the run holds one verify slot). Targets whose tests share
    /// this checkout's Postgres always run one at a time.
    #[arg(long, short)]
    jobs: Option<Jobs>,
    /// Lower the baseline entries that now have fewer survivors, and seed the
    /// targets it has no entries for yet (an owner-reviewed act).
    #[arg(long, conflicts_with = "changed")]
    bless: bool,
}

pub fn run(
    Args {
        modules,
        changed,
        base,
        jobs,
        bless,
    }: Args,
) -> anyhow::Result<()> {
    let root = workspace::root()?;
    // The whole run, like `verify`: another run of this checkout would share
    // its test Postgres, and same-named `#[sqlx::test]` databases would drop
    // each other's, so survivors could read as caught. `runs stop` sees it.
    let _run = crate::lock::take_run_lock(&root)?;
    let vendor = workspace::vendor_dir(&root)?;
    let tool = setup::installed_tool(&root, &vendor, setup::CARGO_MUTANTS)?;
    let target_dir = workspace::metadata(&root)?.target_directory;
    let work = target_dir.join("mutants");
    let (scope, chosen, diff) = plan(&root, &modules, changed, base.as_ref(), &work)?;
    if chosen.is_empty() {
        writeln!(
            std::io::stdout().lock(),
            "mutants: the diff touches no target file; nothing to mutate"
        )?;
        return Ok(());
    }
    let ids: Vec<TargetId> = chosen.iter().map(|t| t.id).collect();
    let baseline = Baseline::load(&root)?;
    if !bless {
        announce_unseeded(&baseline, &ids)?;
    }
    let jobs = jobs.unwrap_or(Jobs::new(NonZeroUsize::MIN));
    let started = Instant::now();
    let mutants = execute(&root, &tool, &chosen, jobs, diff.as_deref(), &work)?;
    let tally = baseline::tally(&mutants);
    let (judgement, blessed) = settle(&baseline, &tally, scope, &ids, bless);
    let run = Run {
        scope,
        targets: &ids,
        took: started.elapsed(),
        mutants: &mutants,
        judgement: &judgement,
    };
    let path = report::write(&crate::report::reports_dir(&target_dir), &run)?;
    write!(std::io::stdout().lock(), "{}", report::summary(&run))?;
    if let Some(next) = blessed {
        next.save(&root)?;
    }
    verdict(&judgement, bless, &path, mutants.len())
}

/// Runs every target of `chosen` under one verify slot (the per-repository
/// budget of heavy runs), returning every verdict.
fn execute(
    root: &Utf8Path,
    tool: &Utf8Path,
    chosen: &[&Target],
    jobs: Jobs,
    diff: Option<&Utf8Path>,
    work: &Utf8Path,
) -> anyhow::Result<Vec<Mutant>> {
    let _slot = slots::take(root)?;
    let mut mutants = Vec::new();
    for target in chosen {
        let invocation = Invocation {
            target,
            jobs,
            diff,
            output: work.join(target.id.to_string()),
        };
        let env = invoke::environment(root, target)?;
        match invoke::run(root, tool, &invocation, &env)? {
            Read::Mutants(found) => mutants.extend(found),
            Read::NothingInDiff => writeln!(
                std::io::stdout().lock(),
                "mutants: target {}: the diff changes no mutable line; nothing to mutate",
                target.id
            )?,
        }
    }
    Ok(mutants)
}

/// Which mutants a run covers: every mutant of the `modules` targets, or
/// with `changed` the changed lines (against `base`) of the targets the diff
/// touches.
fn plan(
    root: &Utf8Path,
    modules: &[TargetId],
    changed: bool,
    base: Option<&GitRev>,
    work: &Utf8Path,
) -> anyhow::Result<(Scope, Vec<&'static Target>, Option<Utf8PathBuf>)> {
    let named = targets::selected(modules);
    if !changed {
        return Ok((Scope::Full, named, None));
    }
    let (diff, changed) = diff::branch_diff(root, base, &named, work)?;
    Ok((
        Scope::Changed,
        targets::touched(&named, &changed),
        Some(diff),
    ))
}

/// Says which of `ids` the baseline has not seeded: their survivors are new.
fn announce_unseeded(baseline: &Baseline, ids: &[TargetId]) -> anyhow::Result<()> {
    let mut out = std::io::stdout().lock();
    for id in ids.iter().filter(|id| !baseline.seeded.contains(id)) {
        writeln!(
            out,
            "mutants: target {id} has no baseline yet: every survivor counts as new \
             (seed it with `cargo xtask mutants --module {id} --bless`, an owner-reviewed act)"
        )?;
    }
    Ok(())
}

/// Judges `found` against `baseline`: entries are stale only after a full
/// run, and only for files of the targets it ran.
pub(crate) fn judge(
    baseline: &Baseline,
    tally: &Tally,
    scope: Scope,
    ran: &[TargetId],
) -> Judgement {
    baseline::judge(baseline, tally, |key: &Key| {
        scope == Scope::Full && owner(&key.file).is_some_and(|id| ran.contains(&id))
    })
}

/// The judgement of a run, and with `bless` the baseline to save: stale
/// entries lowered, unseeded targets seeded. The survivors of a target the
/// run seeds are recorded, not new; a new survivor in a seeded target stays
/// new (blessing never raises an entry).
pub(crate) fn settle(
    baseline: &Baseline,
    tally: &Tally,
    scope: Scope,
    ran: &[TargetId],
    bless: bool,
) -> (Judgement, Option<Baseline>) {
    let mut judgement = judge(baseline, tally, scope, ran);
    if !bless {
        return (judgement, None);
    }
    let next = baseline.blessed(ran, tally, |id, key| owner(&key.file) == Some(id));
    judgement.new = judge(&next, tally, scope, ran).new;
    (judgement, Some(next))
}

/// Fails on a new survivor, and on a stale baseline unless it was blessed.
fn verdict(
    judgement: &Judgement,
    blessed: bool,
    report: &Utf8Path,
    tested: usize,
) -> anyhow::Result<()> {
    if !judgement.new.is_empty() {
        anyhow::bail!(
            "{} function(s) have new surviving mutants (listed above; report: {report}): \
             add a test that fails on each, see it fail, then rerun",
            judgement.new.len()
        );
    }
    if !judgement.lowered.is_empty() && !blessed {
        anyhow::bail!(
            "{} baseline entr(ies) can come down (listed above): rerun with `--bless` to lower \
             them in {}",
            judgement.lowered.len(),
            baseline::PATH
        );
    }
    writeln!(
        std::io::stdout().lock(),
        "mutants: {tested} tested, no new survivors; report: {report}"
    )?;
    Ok(())
}
