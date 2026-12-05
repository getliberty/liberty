//! Entry points of the differ and the recursion that drives it.
//!
//! `reconstruct` takes a target (a right entry) and a list of requests, each
//! with an initial context in the left document, and fills every request with
//! the smallest patch it finds that turns that context into the target:
//!
//! 1. Find candidate left values cheaply, by digest: exact matches of fields
//!    or elements, and objects that share all fields but one.
//! 2. Keep the candidates that are children of a request's context.
//! 3. For every field or element of the target, recurse with one request per
//!    candidate that does not already contain it verbatim.
//! 4. With all sub-patches known, assemble one patch per candidate and offer
//!    it to its request, which keeps the smallest.

use std::cell::Cell;

use liberty_value::Value;

use super::draft::Draft;
use super::request::Request;
use super::tree::{HashIndex, HashList, Shared};
use crate::{Error, Op, Patch};

/// Creates a patch that turns `left` into `right` when applied to `left`.
///
/// Complexity: O(n log n) time for hashing and indexing, where n is the
/// number of values in both documents outside the subtrees they share,
/// plus the differ's search, which is bounded by a work budget of
/// [`WORK_PER_VALUE`] units per value: O(n) in total. Strings cost one unit
/// per 64 bytes compared. When the budget runs out, the remaining values are
/// written out instead of diffed: the patch stays valid, only larger.
///
/// Subtrees both documents share ([`Value::ptr_eq`], as after an edit by
/// path copying) are found first, in O(path × width) for an edited version
/// of `left` (see `tree::Shared`), and are copied without being hashed or
/// searched. So diffing a document against its edited version costs about
/// the edit, not the document.
///
/// Hashing and the search recurse once per nesting level, so a document
/// nested deeper than [`MAX_DEPTH`](crate::MAX_DEPTH) is refused with
/// [`Error::TooDeep`] before any recursion that could exhaust the stack.
pub fn create_patch(left: &Value, right: &Value) -> Result<Patch, Error> {
    let (left, right) = hash_lists(left, right, true)?;
    let index = HashIndex::new(&left);
    let budget = default_budget(&left, &right);
    Ok(Differ::new(&left, &right, &index, Some(budget)).build())
}

/// Work units the differ may spend per value of the two documents. Normal
/// documents (Studio edits, the fixtures, the generated pairs) use under a
/// tenth of it; only adversarial shapes reach it.
pub const WORK_PER_VALUE: u64 = 64;

/// Bytes of string compared per work unit.
const BYTES_PER_UNIT: usize = 64;

/// Both documents flattened and hashed; with `pair`, the subtrees they
/// share are found first and left unhashed.
fn hash_lists<'a>(
    left: &'a Value,
    right: &'a Value,
    pair: bool,
) -> Result<(HashList<'a>, HashList<'a>), Error> {
    let shared = if pair {
        Shared::find(left, right)
    } else {
        Shared::default()
    };
    Ok((
        HashList::new(left, &shared.left)?,
        HashList::new(right, &shared.right)?,
    ))
}

/// The budget of every product diff: [`WORK_PER_VALUE`] per value.
fn default_budget(left: &HashList<'_>, right: &HashList<'_>) -> u64 {
    let values = (left.entries.len() + right.entries.len()) as u64;
    values.saturating_mul(WORK_PER_VALUE)
}

/// Differ settings for tests and benchmarks (feature `testing` only: they
/// can lift the denial-of-service bound, so product builds cannot set them).
#[cfg(feature = "testing")]
#[derive(Clone, Copy, Debug, Default)]
pub struct DiffOptions {
    /// Lift the work budget, to measure how much work a shape would take.
    /// Takes precedence over `budget`.
    pub unbounded: bool,
    /// Total work units instead of [`WORK_PER_VALUE`] per value, to make
    /// the budget run out at every point of a diff.
    pub budget: Option<u64>,
    /// Hash subtrees the documents share instead of pairing them, to show
    /// what the shortcut saves.
    pub hash_shared: bool,
}

/// How much work the differ did: for tests that bound its growth (feature
/// `testing` only).
#[cfg(feature = "testing")]
#[derive(Clone, Copy, Debug, Default)]
pub struct DiffStats {
    /// Work units spent: requests handled, candidates looked up and
    /// matched, alias lookups, string bytes compared (per 64). Never more
    /// than `budget`.
    pub work: u64,
    /// The budget (`None`: unbounded).
    pub budget: Option<u64>,
    /// Whether the budget ran out (some values were written out).
    pub exhausted: bool,
    /// Values hashed, in both documents (a shared subtree counts as one).
    pub hashed: usize,
}

/// [`create_patch`] with explicit options, also reporting the work done
/// (feature `testing` only).
#[cfg(feature = "testing")]
pub fn create_patch_with_stats(
    left: &Value,
    right: &Value,
    options: DiffOptions,
) -> Result<(Patch, DiffStats), Error> {
    let (left, right) = hash_lists(left, right, !options.hash_shared)?;
    let index = HashIndex::new(&left);
    let budget = if options.unbounded {
        None
    } else {
        Some(
            options
                .budget
                .unwrap_or_else(|| default_budget(&left, &right)),
        )
    };
    let differ = Differ::new(&left, &right, &index, budget);
    let patch = differ.build();
    let Usage {
        work,
        budget,
        exhausted,
    } = differ.usage.get();
    let stats = DiffStats {
        work,
        budget,
        exhausted,
        hashed: left.entries.len() + right.entries.len(),
    };
    Ok((patch, stats))
}

/// Creates the patch from `left` to `right` and the patch back from `right`
/// to `left`, sharing the work of hashing both documents.
///
/// Complexity and depth limit: as [`create_patch`], once per direction.
pub fn create_double_patch(left: &Value, right: &Value) -> Result<(Patch, Patch), Error> {
    let (left, right) = hash_lists(left, right, true)?;
    let forward_index = HashIndex::new(&left);
    let backward_index = HashIndex::new(&right);
    let budget = Some(default_budget(&left, &right));
    let forward = Differ::new(&left, &right, &forward_index, budget);
    let backward = Differ::new(&right, &left, &backward_index, budget);
    Ok((forward.build(), backward.build()))
}

/// The work counter of one differ.
#[derive(Clone, Copy)]
struct Usage {
    /// Work units spent; never more than `budget`.
    work: u64,
    /// `None`: unbounded (tests only).
    budget: Option<u64>,
    /// Whether a charge did not fit; then every later charge fails too.
    exhausted: bool,
}

pub(super) struct Differ<'l, 'a> {
    pub(super) left: &'l HashList<'a>,
    pub(super) right: &'l HashList<'a>,
    pub(super) index: &'l HashIndex,
    usage: Cell<Usage>,
}

impl<'l, 'a> Differ<'l, 'a> {
    fn new(
        left: &'l HashList<'a>,
        right: &'l HashList<'a>,
        index: &'l HashIndex,
        budget: Option<u64>,
    ) -> Self {
        Self {
            left,
            right,
            index,
            usage: Cell::new(Usage {
                work: 0,
                budget,
                exhausted: false,
            }),
        }
    }

    /// Spends `units` of the work budget. `false` once it is exhausted: the
    /// caller then stops searching and leaves its requests unfilled, so
    /// their values are written out.
    #[must_use]
    pub(super) fn charge(&self, units: usize) -> bool {
        let mut stats = self.usage.get();
        if stats.exhausted {
            return false;
        }
        let work = stats.work.saturating_add(units as u64);
        // Work that does not fit is not done, so `work` never exceeds the
        // budget.
        if stats.budget.is_some_and(|budget| work > budget) {
            stats.exhausted = true;
        } else {
            stats.work = work;
        }
        self.usage.set(stats);
        !stats.exhausted
    }

    /// Spends the budget for comparing `bytes` of string.
    #[must_use]
    pub(super) fn charge_bytes(&self, bytes: usize) -> bool {
        self.charge(1 + bytes / BYTES_PER_UNIT)
    }

    fn build(&self) -> Patch {
        let root = self.right.entry(0);
        if self.left.entry(0).digest == root.digest {
            return Patch::default();
        }

        let mut requests = [Request::new(None, 0, root.size + 1)];
        self.reconstruct(0, &mut requests);
        let [request] = requests;

        let ops: Vec<Op> = match request.patch {
            Some(drafts) => drafts.into_iter().map(Draft::to_op).collect(),
            None => vec![Op::Value(root.value.clone())],
        };
        Patch::new(ops)
    }

    /// Fills `requests` with patches that produce right entry `idx`.
    ///
    /// Complexity: charged to the work budget (see [`create_patch`]); each
    /// call costs O(requests + candidates × children) units before recursing.
    pub(super) fn reconstruct(&self, idx: usize, requests: &mut [Request<'a>]) {
        if requests.is_empty() {
            return;
        }
        if !self.charge(requests.len()) {
            return;
        }
        let entry = self.right.entry(idx);
        if entry.is_non_empty_object() {
            self.reconstruct_object(idx, requests);
        } else if entry.is_non_empty_array() {
            self.reconstruct_array(idx, requests);
        } else if let Value::String(target) = entry.value {
            self.reconstruct_string(target.as_str(), requests);
        }
    }

    /// Enters left entry `idx` (from its parent) with a blank output value.
    pub(super) fn enter_blank(&self, patch: &mut Vec<Draft<'a>>, idx: usize) {
        let entry = self.left.entry(idx);
        patch.push(match entry.parent {
            None => Draft::Blank,
            Some(parent) if self.left.entry(parent).is_non_empty_object() => {
                Draft::PushFieldBlank(entry.index)
            }
            Some(_) => Draft::PushElementBlank(entry.index),
        });
    }

    /// Enters left entry `idx` (from its parent) with a copy as output value.
    pub(super) fn enter_copy(&self, patch: &mut Vec<Draft<'a>>, idx: usize) {
        let entry = self.left.entry(idx);
        match entry.parent {
            // The root is already on both stacks.
            None => {}
            Some(parent) if self.left.entry(parent).is_non_empty_object() => {
                patch.push(Draft::PushFieldCopy(entry.index));
            }
            Some(_) => patch.push(Draft::PushElementCopy(entry.index)),
        }
    }
}
