//! Keeps surrogate pairs together: an equality may not end in a high
//! surrogate or start with a low one (`adjustDiffForSurrogatePairs` of
//! Sanity's diff-match-patch fork).
//!
//! Ported from `@sanity/diff-match-patch` 3.2.1 (Apache-2.0), modified;
//! see `THIRD-PARTY-NOTICES`.

use crate::dmp::diff::model::{Diff, Op};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Direction {
    Forward,
    Backward,
}

impl Direction {
    fn step(self) -> isize {
        match self {
            Self::Forward => 1,
            Self::Backward => -1,
        }
    }

    fn inverse(self) -> Self {
        match self {
            Self::Forward => Self::Backward,
            Self::Backward => Self::Forward,
        }
    }
}

fn is_high_surrogate(unit: u16) -> bool {
    (0xD800..=0xDBFF).contains(&unit)
}

fn is_low_surrogate(unit: u16) -> bool {
    (0xDC00..=0xDFFF).contains(&unit)
}

pub(crate) fn adjust_for_surrogate_pairs(diffs: &mut Vec<Diff>) {
    let mut i = 0;
    while i < diffs.len() {
        let diff = &diffs[i];
        if let (Some(&first), Some(&last)) = (diff.text.first(), diff.text.last()) {
            let equal = diff.op == Op::Equal;
            if equal && is_high_surrogate(last) {
                deisolate(diffs, i, Direction::Forward);
            }
            if equal && is_low_surrogate(first) {
                deisolate(diffs, i, Direction::Backward);
            }
        }
        i += 1;
    }
    // As in the original, an empty entry directly after a removed one
    // survives.
    let mut i = 0;
    while i < diffs.len() {
        if diffs[i].text.is_empty() {
            diffs.remove(i);
        }
        i += 1;
    }
}

/// Splits one unit off the end (forward) or the start (backward).
fn split_unit(text: &mut Vec<u16>, direction: Direction) -> Option<u16> {
    match direction {
        Direction::Forward => text.pop(),
        Direction::Backward => (!text.is_empty()).then(|| text.remove(0)),
    }
}

/// Adds a unit at the end (forward) or the start (backward).
fn combine_unit(text: &mut Vec<u16>, unit: Option<u16>, direction: Direction) {
    let Some(unit) = unit else { return };
    match direction {
        Direction::Forward => text.push(unit),
        Direction::Backward => text.insert(0, unit),
    }
}

/// `Array.prototype.splice(at, 0, item)` position: negative counts from
/// the end.
fn splice_position(at: isize, len: usize) -> usize {
    if at < 0 {
        len.saturating_sub(at.unsigned_abs())
    } else {
        at.unsigned_abs().min(len)
    }
}

fn index(at: isize) -> Option<usize> {
    usize::try_from(at).ok()
}

/// Moves the isolated surrogate at the edge of equality `i` into the
/// neighbouring edits (or pulls a shared unit into the equality).
fn deisolate(diffs: &mut Vec<Diff>, i: usize, direction: Direction) {
    let inverse = direction.inverse();
    let mut insert_idx: Option<usize> = None;
    let mut delete_idx: Option<usize> = None;
    let Ok(start) = isize::try_from(i) else {
        return;
    };
    let mut j = start + direction.step();
    while let Some(at) = index(j).filter(|at| *at < diffs.len()) {
        if insert_idx.is_some() && delete_idx.is_some() {
            break;
        }
        let entry = &diffs[at];
        if !entry.text.is_empty() {
            match entry.op {
                Op::Insert => {
                    insert_idx.get_or_insert(at);
                }
                Op::Delete => {
                    delete_idx.get_or_insert(at);
                }
                Op::Equal => {
                    if insert_idx.is_none() && delete_idx.is_none() {
                        // Two consecutive equalities: move the unit across.
                        let unit = split_unit(&mut diffs[i].text, direction);
                        combine_unit(&mut diffs[at].text, unit, inverse);
                        return;
                    }
                    break;
                }
            }
        }
        j += direction.step();
    }

    if let (Some(ins), Some(del)) = (insert_idx, delete_idx)
        && shares_unit(&diffs[ins].text, &diffs[del].text, direction)
    {
        let unit = split_unit(&mut diffs[ins].text, inverse);
        split_unit(&mut diffs[del].text, inverse);
        combine_unit(&mut diffs[i].text, unit, direction);
        return;
    }

    move_into_edits(diffs, (i, j), (insert_idx, delete_idx), direction);
}

/// Moves the edge unit of equality `i` into the neighbouring insertion and
/// deletion (`edits`), creating each one that is missing at the splice
/// index `j` where the search for them stopped.
fn move_into_edits(
    diffs: &mut Vec<Diff>,
    (i, j): (usize, isize),
    (insert_idx, mut delete_idx): (Option<usize>, Option<usize>),
    direction: Direction,
) {
    let inverse = direction.inverse();
    let unit = split_unit(&mut diffs[i].text, direction);
    let Some(unit) = unit else { return };
    match insert_idx {
        None => {
            let at = splice_position(j, diffs.len());
            diffs.insert(at, Diff::new(Op::Insert, vec![unit]));
            // Compared with the raw splice index, as in the original.
            if let Some(del) = delete_idx.as_mut()
                && isize::try_from(*del).is_ok_and(|d| d >= j)
            {
                *del += 1;
            }
        }
        Some(ins) => combine_unit(&mut diffs[ins].text, Some(unit), inverse),
    }
    match delete_idx {
        None => {
            let at = splice_position(j, diffs.len());
            diffs.insert(at, Diff::new(Op::Delete, vec![unit]));
        }
        Some(del) => combine_unit(&mut diffs[del].text, Some(unit), inverse),
    }
}

/// Whether both texts have the same unit at the edge facing `direction`.
fn shares_unit(a: &[u16], b: &[u16], direction: Direction) -> bool {
    match direction {
        Direction::Forward => a.last() == b.last(),
        Direction::Backward => a.first() == b.first(),
    }
}

#[cfg(test)]
mod tests {
    use super::splice_position;

    #[test]
    fn splice_position_is_exact_at_the_extremes() {
        assert_eq!(splice_position(-1, 3), 2);
        assert_eq!(splice_position(-5, 3), 0);
        assert_eq!(splice_position(7, 3), 3);
        assert_eq!(splice_position(-1, usize::MAX), usize::MAX - 1);
        assert_eq!(splice_position(isize::MIN, usize::MAX), usize::MAX / 2);
    }
}
