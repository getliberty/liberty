//! The baseline ratchet, the report and the `--changed` diff reading.

use std::collections::BTreeSet;
use std::time::Duration;

use super::baseline::{self, Baseline, Key};
use super::outcomes::{Mutant, Verdict};
use super::report::{self, Run, Scope, Totals};
use super::targets::{TargetId, owner};
use crate::tidy::ratchet::Breach;

const PLAN: &str = "crates/liberty-store/src/write/plan/planner.rs";
const SEQ: &str = "crates/liberty-store/src/log/sequencer.rs";

fn mutant(file: &str, line: u32, function: &str, verdict: Verdict) -> Mutant {
    Mutant {
        file: file.to_owned(),
        line,
        function: Some(function.to_owned()),
        description: format!("{file}:{line}:5: replace {function} with ()"),
        verdict,
    }
}

fn key(file: &str, function: &str) -> Key {
    Key {
        file: file.to_owned(),
        function: Some(function.to_owned()),
    }
}

fn baseline(entries: &[(&str, &str, usize)], seeded: &[TargetId]) -> Baseline {
    Baseline {
        seeded: seeded.iter().copied().collect(),
        allowed: entries
            .iter()
            .map(|(file, function, count)| (key(file, function), *count))
            .collect(),
    }
}

#[test]
fn survivors_count_per_function_and_ignore_other_verdicts() {
    let found = baseline::tally(&[
        mutant(PLAN, 3, "plan", Verdict::Survived),
        mutant(PLAN, 9, "plan", Verdict::Survived),
        mutant(PLAN, 12, "plan", Verdict::Caught),
        mutant(SEQ, 4, "next", Verdict::Timeout),
    ]);
    assert_eq!(
        found.survived.into_iter().collect::<Vec<_>>(),
        [(key(PLAN, "plan"), 2)]
    );
}

#[test]
fn a_new_survivor_fails_and_fewer_survivors_ask_to_lower() {
    let base = baseline(
        &[(PLAN, "plan", 2), (SEQ, "next", 1)],
        &[TargetId::StoreWrite],
    );
    let found = baseline::tally(&[
        mutant(PLAN, 3, "plan", Verdict::Survived),
        mutant(SEQ, 4, "next", Verdict::Survived),
        mutant(SEQ, 8, "next", Verdict::Survived),
    ]);
    let judgement = baseline::judge(&base, &found, |_| true);
    assert_eq!(
        judgement.new,
        [Breach::Over {
            key: key(SEQ, "next"),
            found: 2,
            allowed: 1
        }]
    );
    assert_eq!(
        judgement.lowered,
        [Breach::Stale {
            key: key(PLAN, "plan"),
            found: 1,
            allowed: 2
        }]
    );
    // A partial (`--changed`) run never asks to lower: it saw some mutants only.
    let partial = baseline::judge(&base, &found, |_| false);
    assert_eq!(partial.lowered, []);
    assert_eq!(partial.new.len(), 1);
}

#[test]
fn bless_lowers_seeded_targets_seeds_new_ones_and_never_raises() {
    let base = baseline(
        &[(PLAN, "plan", 2), (PLAN, "other", 1)],
        &[TargetId::StoreWrite],
    );
    let found = baseline::tally(&[
        mutant(PLAN, 3, "plan", Verdict::Survived),
        mutant(PLAN, 5, "plan", Verdict::Survived),
        mutant(PLAN, 6, "plan", Verdict::Survived),
        mutant(PLAN, 7, "fresh", Verdict::Survived),
        mutant(SEQ, 4, "next", Verdict::Survived),
    ]);
    let owns = |id, key: &Key| owner(&key.file) == Some(id);
    let next = base.blessed(&[TargetId::StoreWrite, TargetId::StoreLog], &found, owns);
    assert_eq!(
        next.allowed.into_iter().collect::<Vec<_>>(),
        [(key(SEQ, "next"), 1), (key(PLAN, "plan"), 2)],
        "plan stays at 2 (3 found is new, not blessed), other drops to 0, fresh is not added, \
         store-log is seeded"
    );
    let seeded: BTreeSet<TargetId> = [TargetId::StoreWrite, TargetId::StoreLog].into();
    assert_eq!(next.seeded, seeded);
}

#[test]
fn the_baseline_file_round_trips_and_rejects_unknown_fields() {
    let base = baseline(&[(PLAN, "Planner::plan", 2)], &[TargetId::StoreWrite]);
    let text = base.render().unwrap();
    assert!(
        text.starts_with("# Surviving mutants per function"),
        "{text}"
    );
    assert!(text.contains("seeded = [\"store-write\"]"), "{text}");
    assert_eq!(Baseline::parse(&text).unwrap(), base);
    let unknown = "[[survivor]]\nfile = \"a.rs\"\ncount = 1\nline = 3\n";
    assert!(Baseline::parse(unknown).is_err());
    let no_function = Baseline::parse("[[survivor]]\nfile = \"a.rs\"\ncount = 1\n").unwrap();
    assert_eq!(no_function.allowed.keys().next().unwrap().function, None);
}

#[test]
fn the_report_lists_survivors_and_timeouts_per_file_with_totals() {
    let mutants = [
        mutant(PLAN, 3, "plan", Verdict::Survived),
        mutant(PLAN, 4, "plan", Verdict::Caught),
        mutant(SEQ, 4, "next", Verdict::Timeout),
        mutant(SEQ, 5, "next", Verdict::Unviable),
    ];
    let base = baseline(&[], &[]);
    let judgement = baseline::judge(&base, &baseline::tally(&mutants), |_| true);
    let run = Run {
        scope: Scope::Full,
        targets: &[TargetId::StoreWrite],
        took: Duration::from_secs(7),
        mutants: &mutants,
        judgement: &judgement,
    };
    let dir = tempfile::tempdir().unwrap();
    let dir = camino::Utf8Path::from_path(dir.path()).unwrap();
    let path = report::write(dir, &run).unwrap();
    let json: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    assert_eq!(json["files"][PLAN]["survived"][0]["line"], 3);
    assert_eq!(json["files"][SEQ]["timeout"][0]["line"], 4);
    assert_eq!(json["totals"]["unviable"], 1);
    assert_eq!(json["new_survivors"].as_array().unwrap().len(), 1);
    let summary = report::summary(&run);
    assert!(
        summary.starts_with("mutants: 4 tested in 7s: 1 caught, 1 survived"),
        "{summary}"
    );
    assert!(
        summary.contains(&format!("{PLAN}:3:5: replace plan with ()")),
        "{summary}"
    );
    assert_eq!(Totals::of(&mutants).timeout, 1);
}

#[test]
fn only_a_full_run_judges_entries_stale_and_only_in_the_targets_it_ran() {
    use super::command::judge;
    let base = baseline(
        &[(PLAN, "plan", 1), (SEQ, "next", 1)],
        &[TargetId::StoreWrite],
    );
    let none = baseline::tally(&[]);
    let full = judge(&base, &none, Scope::Full, &[TargetId::StoreWrite]);
    assert_eq!(
        full.lowered,
        [Breach::Stale {
            key: key(PLAN, "plan"),
            found: 0,
            allowed: 1
        }],
        "store-log did not run: its entry is not judged"
    );
    let changed = judge(&base, &none, Scope::Changed, &[TargetId::StoreWrite]);
    assert_eq!(changed.lowered, []);
}

#[test]
fn a_seeding_bless_records_survivors_but_a_seeded_target_still_fails_on_new_ones() {
    use super::command::settle;
    let base = baseline(&[(PLAN, "plan", 1)], &[TargetId::StoreWrite]);
    let found = baseline::tally(&[
        mutant(PLAN, 3, "plan", Verdict::Survived),
        mutant(PLAN, 4, "plan", Verdict::Survived),
        mutant(SEQ, 4, "next", Verdict::Survived),
    ]);
    let ran = [TargetId::StoreWrite, TargetId::StoreLog];
    let (plain, none) = settle(&base, &found, Scope::Full, &ran, false);
    assert_eq!(
        plain.new.len(),
        2,
        "unseeded store-log counts as new: {plain:?}"
    );
    assert_eq!(none, None);
    let (blessed, next) = settle(&base, &found, Scope::Full, &ran, true);
    assert_eq!(
        blessed.new,
        [Breach::Over {
            key: key(PLAN, "plan"),
            found: 2,
            allowed: 1
        }],
        "store-log is seeded; store-write's extra survivor is still new"
    );
    let next = next.unwrap();
    assert_eq!(next.allowed.get(&key(SEQ, "next")), Some(&1));
    assert_eq!(next.allowed.get(&key(PLAN, "plan")), Some(&1));
}

#[test]
fn a_timeout_keeps_its_function_from_being_lowered_or_failing() {
    use super::command::settle;
    let base = baseline(&[(PLAN, "plan", 2)], &[TargetId::StoreWrite]);
    // One survivor and one timeout: the timeout may be a survivor on a
    // quieter machine, so the entry stays at 2 and nothing is new.
    let found = baseline::tally(&[
        mutant(PLAN, 3, "plan", Verdict::Survived),
        mutant(PLAN, 4, "plan", Verdict::Timeout),
        mutant(SEQ, 5, "next", Verdict::Timeout),
    ]);
    let ran = [TargetId::StoreWrite];
    let (judgement, next) = settle(&base, &found, Scope::Full, &ran, true);
    assert_eq!(judgement.new, []);
    assert_eq!(judgement.lowered, []);
    assert_eq!(next.unwrap().allowed.get(&key(PLAN, "plan")), Some(&2));
    // Seeding counts a timeout as a survivor.
    let (_, seeded) = settle(&base, &found, Scope::Full, &[TargetId::StoreLog], true);
    assert_eq!(seeded.unwrap().allowed.get(&key(SEQ, "next")), Some(&1));
}
