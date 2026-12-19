//! `cargo xtask mutants`: mutation testing of the critical modules with
//! cargo-mutants (pinned in `.config/tools.toml`, installed by `setup`). A
//! surviving mutant is a change to the code that no test notices: a test that
//! was never seen failing. The run tests every mutant of the chosen targets
//! (`--module`), or with `--changed` only those on lines the branch changes,
//! one cargo-mutants run per target under one verify slot, then judges the
//! survivors per function against `.config/mutants-baseline.toml` with tidy's
//! count ratchet: a new survivor fails, fewer lower the entry (`--bless`).
//! Not part of `verify` or `ready` (too slow); `docs/verification.md`
//! says which diffs run it.
//!
//! - `baseline`: the surviving-mutant baseline: how many mutants of each function survived when
//!   its target was seeded.
//! - `diff`: the branch diff of `--changed`: at the merge-base, in a fixed form, refusing untracked
//!   target files.
//! - `growth`: whether the baseline only shrank versus the base revision (the tidy rule
//!   `mutants-baseline`), the decisions that sanction seeding a target, and entries whose file or
//!   function is gone.
//! - `command`: the arguments, which targets a run covers, and the verdict against the baseline.
//! - `invoke`: one cargo-mutants run over one target: its command line, the environment its
//!   tests need, and its verdicts.
//! - `outcomes`: reading what cargo-mutants decided (`mutants.out/outcomes.json`).
//! - `report`: the run's report in `target/verify/reports/mutants.json` and the printed summary.
//! - `targets`: the critical modules mutation testing covers, and which of them a diff touches.

mod baseline;
mod command;
mod diff;
mod growth;
mod invoke;
mod outcomes;
mod report;
mod targets;

#[cfg(test)]
mod tests;

pub(crate) use baseline::{Baseline, PATH as BASELINE_PATH};
pub use command::{Args, run};
pub(crate) use growth::{growth, orphans, sanctioned};
