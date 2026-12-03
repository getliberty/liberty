//! [`fill`]: weighted water-filling with floors and ceilings, the
//! allocation `MemoryPlan` sizes its budgets with.
//!
//! Each claim gets `level × weight` bytes clamped to `[floor, ceiling]`,
//! at the highest `level` whose total fits the budget, and never above the
//! plain proportional level `budget / Σ weight`: a claim held down by its
//! ceiling leaves its bytes as headroom instead of handing them to the
//! others (the host's page cache, PostgreSQL and the process itself use
//! them), while a claim raised to its floor takes its extra from the
//! others, largest weight first. This is weighted max-min fairness
//! (progressive filling, as in max-min fair bandwidth allocation) with a
//! cap at the proportional share.

/// One budget's claim on the memory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Claim {
    /// Its share relative to the other claims.
    pub(super) weight: u64,
    /// The least it may get (`MemoryPlan`: one largest request of its
    /// kind).
    pub(super) floor: u64,
    /// The most it may get.
    pub(super) ceiling: u64,
}

impl Claim {
    /// What this claim gets at `level` bytes per weight unit.
    fn at(self, level: u64) -> u64 {
        level
            .saturating_mul(self.weight)
            .clamp(self.floor, self.ceiling.max(self.floor))
    }
}

/// The bytes each of `claims` gets of `budget`, in order: every claim
/// within its floor and ceiling (a ceiling below the floor counts as the
/// floor), the total at most `budget` unless the floors alone exceed it
/// (then every claim gets its floor). `O(n log budget)` for `n` claims: a
/// binary search over the level, each step summing the claims.
pub(super) fn fill<const N: usize>(budget: u64, claims: [Claim; N]) -> [u64; N] {
    let total = |level: u64| {
        claims
            .iter()
            .fold(0_u64, |sum, claim| sum.saturating_add(claim.at(level)))
    };
    let weights = claims.iter().map(|claim| claim.weight).sum::<u64>();
    // The proportional level: above it no claim may rise.
    let (mut low, mut high) = (0, budget.checked_div(weights).unwrap_or(0));
    if total(high) > budget {
        // The largest level whose total fits; `low` fits unless the floors
        // alone do not, and then every claim stays at its floor.
        while low < high {
            let middle = low + (high - low).div_ceil(2);
            if total(middle) <= budget {
                low = middle;
            } else {
                high = middle - 1;
            }
        }
        high = low;
    }
    claims.map(|claim| claim.at(high))
}

#[cfg(test)]
mod tests {
    use super::{Claim, fill};

    const fn claim(weight: u64, floor: u64, ceiling: u64) -> Claim {
        Claim {
            weight,
            floor,
            ceiling,
        }
    }

    #[test]
    fn unbound_claims_split_the_budget_by_weight() {
        let sizes = fill(1000, [claim(3, 0, u64::MAX), claim(1, 0, u64::MAX)]);
        assert_eq!(sizes, [750, 250]);
    }

    /// A ceiling's surplus stays unallocated: it is headroom, not a gift.
    #[test]
    fn a_ceiling_leaves_its_surplus_unallocated() {
        let sizes = fill(1000, [claim(1, 0, 100), claim(1, 0, u64::MAX)]);
        assert_eq!(sizes, [100, 500]);
    }

    /// A floor takes its extra from the claims that have room.
    #[test]
    fn a_floor_shrinks_the_others_to_fit() {
        let sizes = fill(1000, [claim(1, 800, u64::MAX), claim(3, 0, u64::MAX)]);
        assert_eq!(sizes, [800, 198]);
        assert!(sizes.iter().sum::<u64>() <= 1000);
    }

    #[test]
    fn floors_above_the_budget_leave_every_claim_at_its_floor() {
        let sizes = fill(
            100,
            [claim(1, 80, 1000), claim(1, 60, 1000), claim(1, 0, 9)],
        );
        assert_eq!(sizes, [80, 60, 0]);
    }

    /// Every allocation stays within its bounds and, when the floors fit,
    /// within the budget, over a sweep of budgets and shapes.
    #[test]
    fn every_size_is_bounded_and_the_total_fits() {
        let shapes = [
            [
                claim(12, 256, u64::MAX),
                claim(4, 832, 4096),
                claim(8, 977, 2048),
            ],
            [claim(1, 0, 0), claim(5, 10, 20), claim(0, 7, 7)],
            [claim(2, 0, u64::MAX), claim(2, 0, u64::MAX), claim(1, 1, 1)],
        ];
        for claims in shapes {
            let floors: u64 = claims.iter().map(|claim| claim.floor).sum();
            for budget in [0, 1, 7, 100, 999, 2065, 5000, 1 << 40, u64::MAX] {
                let sizes = fill(budget, claims);
                for (size, claim) in sizes.iter().zip(claims) {
                    assert!(*size >= claim.floor && *size <= claim.ceiling.max(claim.floor));
                }
                let total = sizes.iter().fold(0_u64, |a, b| a.saturating_add(*b));
                if floors <= budget {
                    assert!(total <= budget, "{budget}: {sizes:?}");
                } else {
                    assert_eq!(total, floors, "{budget}: {sizes:?}");
                }
            }
        }
    }
}
