//! Exports generated pairs for the mendoza-js cross-check in
//! `tests/fixtures/crosscheck/` (it needs node; see its `README.md`):
//!
//! ```sh
//! CROSSCHECK_OUT=$OUT/pairs.jsonl \
//!   cargo test -p liberty-mendoza --test it exports -- --ignored
//! ```

use std::fmt::Write as _;

use liberty_mendoza::{apply_patch, create_patch};
use proptest::strategy::{Strategy, ValueTree};
use proptest::test_runner::TestRunner;
use serde_json::{Value, json};

use crate::documents::{apply, diff, value};
use crate::strategies::{Dice, edit, pair, reference_list_pair, sanity_pair, sibling_copy};

type Document = liberty_value::Value;

fn dump(lines: &mut String, strategy: &impl Strategy<Value = (Value, Value)>, count: usize) {
    let mut runner = TestRunner::deterministic();
    for _ in 0..count {
        let (left, right) = strategy.new_tree(&mut runner).expect("tree").current();
        let patch = diff(&left, &right).expect("shallow documents diff");
        let applied = apply(&left, &patch);
        assert_eq!(
            applied.as_ref(),
            Ok(&right),
            "our own apply reproduces right"
        );
        writeln!(
            lines,
            "{}",
            json!({"left": left, "right": right, "patch": patch})
        )
        .expect("formats");
    }
}

/// One pair whose sides share storage, diffed with the shared-subtree
/// shortcut. The patch may differ from the one for the same documents
/// parsed apart; mendoza-js must still apply it.
fn dump_shared(lines: &mut String, left: &Document, right: &Document) {
    let patch = create_patch(left, right).expect("shallow documents diff");
    let applied = apply_patch(left, &patch).expect("our own patch applies");
    assert!(applied.same_as(right), "our own apply reproduces right");
    writeln!(
        lines,
        "{}",
        json!({"left": Value::from(left), "right": Value::from(right), "patch": patch})
    )
    .expect("formats");
}

/// Generated documents and versions of them edited by path copying
/// (`strategies::edit`), diffed both ways, so the shortcut runs.
fn dump_edited(lines: &mut String, strategy: &impl Strategy<Value = (Value, Value)>, count: u64) {
    let mut runner = TestRunner::deterministic();
    for seed in 0..count {
        let (left, _) = strategy.new_tree(&mut runner).expect("tree").current();
        let left = value(&left);
        let right = edit(&left, &mut Dice(seed));
        dump_shared(lines, &left, &right);
        dump_shared(lines, &right, &left);
    }
}

/// Generated pairs (20,000 arbitrary, 2,000 Sanity-like, 500 long reference
/// lists, where the candidate search is capped) with our patches; then
/// 2 × 2,500 pairs sharing storage and the sibling copy, both ways.
#[test]
#[ignore = "requires: node"]
fn export_cross_check_pairs() {
    let path = std::env::var("CROSSCHECK_OUT").expect("CROSSCHECK_OUT is set");
    let mut lines = String::new();
    dump(&mut lines, &pair(), 20_000);
    dump(&mut lines, &sanity_pair(), 2_000);
    dump(&mut lines, &reference_list_pair(), 500);
    dump_edited(&mut lines, &pair(), 2_000);
    dump_edited(&mut lines, &sanity_pair(), 500);
    let (left, right) = sibling_copy();
    dump_shared(&mut lines, &left, &right);
    dump_shared(&mut lines, &right, &left);
    std::fs::write(path, lines).expect("writes");
}
