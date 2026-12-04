//! The probe side of a join (`eval::join`), once per filter evaluation:
//! the term's keys, evaluated in the filter's frame, looked up in its
//! index.
//!
//! **Cost.** The keys (`keys::Keys::lookup`) are evaluated as the scan evaluates them for its
//! first domain document (the domain is not empty here). A lookup is one
//! hash, `O(1)`, charged a step and the bytes hashed; the runs of several
//! keys are merged in `O(c log c)` for `c` positions, a step per position
//! and a unit per comparison. Both are paid from the slot's credit
//! (`scan`), checked before the work: when they do not fit, the
//! evaluation tests the whole domain instead. The buffers live in
//! [`Scratch`], reused by every evaluation: a probe allocates nothing
//! once they have grown.

use std::ops::Range;

use foldhash::fast::RandomState;

use super::index::{KeyIndex, keyed, text_key};
use crate::Error;
use crate::eval::{Evaluator, probe_bytes, read_steps, work_steps};
use crate::ir::{KeyTest, Term};
use crate::source::DocumentSource;
use crate::value::Value;

/// The buffers of the probes of one evaluation.
#[derive(Debug, Default)]
pub(super) struct Scratch {
    /// The hashed keys of one lookup, and the bytes each hashes.
    hashes: Vec<(u64, usize)>,
    /// The runs they found.
    runs: Vec<Range<u32>>,
    /// Those runs merged.
    pub(super) merged: Vec<u32>,
}

/// The documents the term may hold for, positions ascending: one run of
/// the index, or [`Scratch::merged`].
pub(super) enum Candidates<'i> {
    Run(&'i [u32]),
    Merged,
}

/// The candidates of the term with `index` for the key values `keys`;
/// `None` when the lookups do not decide them (a key `in` that is not an
/// array) or `credit` cannot pay for them.
pub(super) fn candidates<'i, S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'_, S>,
    (hasher, term, index): (&RandomState, Term, &'i KeyIndex),
    keys: &[Value],
    credit: &mut u64,
    scratch: &mut Scratch,
) -> Result<Option<Candidates<'i>>, Error> {
    scratch.hashes.clear();
    scratch.runs.clear();
    let Some(others) = hash_keys(hasher, term, keys, &mut scratch.hashes) else {
        return Ok(None);
    };
    let cost = scratch
        .hashes
        .iter()
        .map(|&(_, bytes)| 1 + read_steps(probe_bytes(bytes)))
        .fold(0_u64, u64::saturating_add);
    let Some(left) = credit.checked_sub(cost) else {
        return Ok(None);
    };
    *credit = left;
    for &(hash, bytes) in &scratch.hashes {
        ev.visit(1)?;
        ev.read(probe_bytes(bytes))?;
        scratch.runs.push(index.get(hash));
    }
    if others {
        scratch.runs.push(index.others());
    }
    scratch.runs.retain(|run| !run.is_empty());
    match scratch.runs.as_slice() {
        [] => Ok(Some(Candidates::Run(&[]))),
        [run] => Ok(Some(Candidates::Run(index.slice(run.clone())))),
        runs => {
            let count: usize = runs.iter().map(ExactSizeIterator::len).sum();
            let Some(left) = credit.checked_sub(merge_steps(count)) else {
                return Ok(None);
            };
            *credit = left;
            merge(ev, index, runs, &mut scratch.merged)?;
            Ok(Some(Candidates::Merged))
        }
    }
}

/// Hashes the key values `keys` of `term` into `hashes` (each with the
/// bytes it hashed); `None` when no lookup decides the term (a key `in`
/// that is not an array), else whether the documents with no key value
/// (`others`) are candidates too.
fn hash_keys(
    hasher: &RandomState,
    term: Term,
    keys: &[Value],
    hashes: &mut Vec<(u64, usize)>,
) -> Option<bool> {
    let mut hash = |value: &Value| {
        if let Some(key) = keyed(hasher, value) {
            hashes.push(key);
        }
    };
    let mut others = false;
    match term {
        Term::Key {
            test: KeyTest::Equal,
            ..
        } => keys.iter().for_each(&mut hash),
        // `value in key` is null (or a path match) unless `key` is an
        // array: no lookup decides it.
        Term::Key {
            test: KeyTest::In, ..
        } => match keys {
            [Value::Array(items)] => items.iter().for_each(&mut hash),
            _ => return None,
        },
        Term::Key {
            test: KeyTest::Contains,
            ..
        } => {
            keys.iter().for_each(&mut hash);
            // `key in value` is null for a value that is not an array.
            others = true;
        }
        // `references()`'s ids: strings, and the strings of arrays.
        Term::References => {
            for key in keys {
                let ids: &[Value] = match key {
                    Value::Array(items) => items,
                    id => std::slice::from_ref(id),
                };
                for id in ids.iter().filter_map(Value::as_str) {
                    hashes.push((text_key(hasher, id), id.len()));
                }
            }
        }
    }
    Some(others)
}

/// The most steps merging runs of `count` positions charges ([`merge`]).
fn merge_steps(count: usize) -> u64 {
    count as u64 + work_steps(count.saturating_mul(log2(count)))
}

/// `runs` of `index` as one ascending run without repeats, in `out`.
fn merge<S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'_, S>,
    index: &KeyIndex,
    runs: &[Range<u32>],
    out: &mut Vec<u32>,
) -> Result<(), Error> {
    let count: usize = runs.iter().map(ExactSizeIterator::len).sum();
    ev.visit(count)?;
    ev.work(count.saturating_mul(log2(count)))?;
    out.clear();
    for run in runs {
        out.extend_from_slice(index.slice(run.clone()));
    }
    out.sort_unstable();
    out.dedup();
    Ok(())
}

/// `⌈log₂ n⌉`, at least 1.
fn log2(n: usize) -> usize {
    (n.saturating_sub(1).bit_width() as usize).max(1)
}
