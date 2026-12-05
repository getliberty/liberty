//! Myers' O(ND) diff: find the middle snake, split there and recurse.
//!
//! Ported from `@sanity/diff-match-patch` 3.2.1 (Apache-2.0), modified;
//! see `THIRD-PARTY-NOTICES`.

use crate::dmp::diff::compute::{Budget, do_diff};
use crate::dmp::diff::model::{Diff, Op};
use crate::dmp::text::{to_i64, to_usize};

/// The original's fill of both frontiers: the furthest x on a diagonal no
/// path has reached yet, one before the text's start. A number the
/// algorithm computes with (compares, copies), as in the original.
const UNREACHED: i64 = -1;

/// The frontier slot of offset `i`. Frontiers hold `v_length + 2` slots:
/// every read and write of a round `d < max_d` lies in `[1, v_length - 1]`
/// (the collision checks guard their own index to `[0, v_length)`); only
/// the start slot `v_offset + 1` can lie past that, when `max_d <= 1` (the
/// original's array grows there), and the `+ 2` exists for it alone.
fn at(i: i64) -> usize {
    debug_assert!(i >= 0, "frontier index {i} below 0");
    to_usize(i)
}

/// The texts and the geometry of the frontiers, fixed for one bisection.
struct Grid<'t> {
    text1: &'t [u16],
    text2: &'t [u16],
    len1: i64,
    len2: i64,
    v_offset: i64,
    v_length: i64,
    delta: i64,
}

impl Grid<'_> {
    /// `charAt`: `None` stands for the empty string JS returns out of range.
    fn unit1(&self, i: i64) -> Option<&u16> {
        self.text1.get(to_usize(i)).filter(|_| i >= 0)
    }

    fn unit2(&self, i: i64) -> Option<&u16> {
        self.text2.get(to_usize(i)).filter(|_| i >= 0)
    }
}

/// One direction's search: the furthest x per diagonal, and how many
/// diagonals it has closed at each end (`k_start`, `k_end`).
struct Frontier {
    v: Vec<i64>,
    k_start: i64,
    k_end: i64,
}

impl Frontier {
    /// Sized as [`at`] says, with the start slot at x = 0.
    fn new(grid: &Grid<'_>) -> Self {
        let mut v = vec![UNREACHED; to_usize(grid.v_length) + 2];
        v[at(grid.v_offset + 1)] = 0;
        Self {
            v,
            k_start: 0,
            k_end: 0,
        }
    }

    fn get(&self, i: i64) -> i64 {
        self.v[at(i)]
    }

    /// The x a path on diagonal `k` (slot `k_offset`) reaches in round `d`
    /// before its snake: one step down or right from a neighbour.
    fn furthest(&self, k: i64, d: i64, k_offset: i64) -> i64 {
        if k == -d || (k != d && self.get(k_offset - 1) < self.get(k_offset + 1)) {
            self.get(k_offset + 1)
        } else {
            self.get(k_offset - 1) + 1
        }
    }
}

/// Gives up, as the original does at its deadline, once `budget` is spent.
pub(crate) fn bisect(text1: &[u16], text2: &[u16], budget: &mut Budget) -> Vec<Diff> {
    let len1 = to_i64(text1.len());
    let len2 = to_i64(text2.len());
    let max_d = (len1 + len2 + 1) / 2;
    let grid = Grid {
        text1,
        text2,
        len1,
        len2,
        v_offset: max_d,
        v_length: 2 * max_d,
        delta: len1 - len2,
    };
    let mut forward = Frontier::new(&grid);
    let mut reverse = Frontier::new(&grid);
    // With an odd total length the front path collides with the reverse
    // path.
    let front = grid.delta % 2 != 0;
    // Snake steps walked since the budget was last charged.
    let mut walked: i64 = 0;
    for d in 0..max_d {
        // A round visits up to 2d + 1 diagonals each way, plus the snakes.
        if !budget.spend((2 * d + 1 + walked).unsigned_abs()) {
            break;
        }
        walked = 0;
        let collision = forward_round(
            &grid,
            d,
            &mut forward,
            front.then_some(&reverse),
            &mut walked,
        )
        .or_else(|| {
            reverse_round(
                &grid,
                d,
                &mut reverse,
                (!front).then_some(&forward),
                &mut walked,
            )
        });
        if let Some((x, y)) = collision {
            return split(text1, text2, x, y, budget);
        }
    }
    // No commonality at all, or out of budget.
    vec![
        Diff::new(Op::Delete, text1.to_vec()),
        Diff::new(Op::Insert, text2.to_vec()),
    ]
}

/// Walks the front path one step on every open diagonal; the middle snake's
/// end when it meets the reverse path (`reverse`, checked only when the
/// total length is odd).
fn forward_round(
    grid: &Grid<'_>,
    d: i64,
    path: &mut Frontier,
    reverse: Option<&Frontier>,
    walked: &mut i64,
) -> Option<(i64, i64)> {
    let mut k1 = -d + path.k_start;
    while k1 <= d - path.k_end {
        let k1_offset = grid.v_offset + k1;
        let mut x1 = path.furthest(k1, d, k1_offset);
        let mut y1 = x1 - k1;
        while x1 < grid.len1 && y1 < grid.len2 && grid.unit1(x1) == grid.unit2(y1) {
            x1 += 1;
            y1 += 1;
            *walked += 1;
        }
        path.v[at(k1_offset)] = x1;
        if x1 > grid.len1 {
            path.k_end += 2;
        } else if y1 > grid.len2 {
            path.k_start += 2;
        } else if let Some(reverse) = reverse {
            let k2_offset = grid.v_offset + grid.delta - k1;
            if k2_offset >= 0 && k2_offset < grid.v_length && reverse.get(k2_offset) != UNREACHED {
                let x2 = grid.len1 - reverse.get(k2_offset);
                if x1 >= x2 {
                    return Some((x1, y1));
                }
            }
        }
        k1 += 2;
    }
    None
}

/// Walks the reverse path one step on every open diagonal; the middle
/// snake's start when it meets the front path (`forward`, checked only
/// when the total length is even).
fn reverse_round(
    grid: &Grid<'_>,
    d: i64,
    path: &mut Frontier,
    forward: Option<&Frontier>,
    walked: &mut i64,
) -> Option<(i64, i64)> {
    let (len1, len2) = (grid.len1, grid.len2);
    let mut k2 = -d + path.k_start;
    while k2 <= d - path.k_end {
        let k2_offset = grid.v_offset + k2;
        let mut x2 = path.furthest(k2, d, k2_offset);
        let mut y2 = x2 - k2;
        while x2 < len1 && y2 < len2 && grid.unit1(len1 - x2 - 1) == grid.unit2(len2 - y2 - 1) {
            x2 += 1;
            y2 += 1;
            *walked += 1;
        }
        path.v[at(k2_offset)] = x2;
        if x2 > len1 {
            path.k_end += 2;
        } else if y2 > len2 {
            path.k_start += 2;
        } else if let Some(forward) = forward {
            let k1_offset = grid.v_offset + grid.delta - k2;
            if k1_offset >= 0 && k1_offset < grid.v_length && forward.get(k1_offset) != UNREACHED {
                let x1 = forward.get(k1_offset);
                let y1 = grid.v_offset + x1 - k1_offset;
                if x1 >= len1 - x2 {
                    return Some((x1, y1));
                }
            }
        }
        k2 += 2;
    }
    None
}

/// Splits both texts at the middle snake and diffs the halves.
fn split(text1: &[u16], text2: &[u16], x: i64, y: i64, budget: &mut Budget) -> Vec<Diff> {
    let x = to_usize(x).min(text1.len());
    let y = to_usize(y).min(text2.len());
    let mut diffs = do_diff(&text1[..x], &text2[..y], budget);
    diffs.extend(do_diff(&text1[x..], &text2[y..], budget));
    diffs
}

#[cfg(test)]
mod tests {
    use super::*;

    fn units(text: &str) -> Vec<u16> {
        text.encode_utf16().collect()
    }

    /// diff-match-patch's `testDiffBisect`.
    #[test]
    fn finds_the_middle_snake_as_the_original_does() {
        let diffs = bisect(&units("cat"), &units("map"), &mut Budget(u64::MAX));
        let expected = [
            (Op::Delete, "c"),
            (Op::Insert, "m"),
            (Op::Equal, "a"),
            (Op::Delete, "t"),
            (Op::Insert, "p"),
        ]
        .map(|(op, text)| Diff::new(op, units(text)));
        assert_eq!(diffs, expected);
    }

    /// The shortest texts touch the frontiers' first and last slots; the
    /// outputs are the reference's (`diff_bisect_` of diff-match-patch).
    #[test]
    fn short_texts_give_the_references_diffs() {
        use Op::{Delete, Equal, Insert};
        type Expected = &'static [(Op, &'static str)];
        let cases: [(&str, &str, Expected); 6] = [
            ("", "", &[(Delete, ""), (Insert, "")]),
            ("a", "", &[(Delete, "a"), (Insert, "")]),
            ("", "a", &[(Delete, ""), (Insert, "a")]),
            ("a", "b", &[(Delete, "a"), (Insert, "b")]),
            ("xy", "y", &[(Delete, "x"), (Equal, "y")]),
            ("xy", "yx", &[(Delete, "x"), (Equal, "y"), (Insert, "x")]),
        ];
        for (a, b, expected) in cases {
            let diffs = bisect(&units(a), &units(b), &mut Budget(u64::MAX));
            let expected: Vec<Diff> = expected
                .iter()
                .map(|&(op, text)| Diff::new(op, units(text)))
                .collect();
            assert_eq!(diffs, expected, "{a:?} -> {b:?}");
        }
    }
}
