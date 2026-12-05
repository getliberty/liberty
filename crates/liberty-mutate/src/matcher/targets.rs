//! Drops repeated targets of one matched value (`crate::Semantics::ContentLake`).

use std::cmp::Ordering;

use crate::context::Context;
use crate::error::Fault;
use crate::path::{Expr, to_path};

/// Drops repeated targets ([`crate::Semantics::ContentLake`]), keeping
/// each first occurrence in place. A path union can name thousands of
/// targets, so this sorts positions instead of scanning pairwise:
/// O(t log t) time, O(t) extra space, and `t` units of the work budget.
pub(crate) fn dedup_targets(targets: &mut Vec<Expr>, ctx: &mut Context) -> Result<(), Fault> {
    if targets.len() < 2 {
        return Ok(());
    }
    ctx.charge(targets.len())?;
    let mut order: Vec<usize> = (0..targets.len()).collect();
    // Stable, so equal targets stay in written order: the first is kept.
    order.sort_by(|&a, &b| target_order(&targets[a], &targets[b]));
    let mut keep = vec![true; targets.len()];
    for pair in order.windows(2) {
        if let [first, next] = *pair
            && targets[first] == targets[next]
        {
            keep[next] = false;
        }
    }
    let mut position = 0;
    targets.retain(|_| {
        position += 1;
        keep[position - 1]
    });
    Ok(())
}

/// A total order on targets in which equal targets ([`Expr`]'s `==`, where
/// `-0 == 0`) are neighbours.
fn target_order(a: &Expr, b: &Expr) -> Ordering {
    // `+ 0.0` turns `-0` into `0`, so `total_cmp` agrees with `==`.
    let number = |n: f64| n + 0.0;
    let bound = |n: Option<f64>| n.map(number);
    let cmp_bound = |x: Option<f64>, y: Option<f64>| match (bound(x), bound(y)) {
        (Some(x), Some(y)) => x.total_cmp(&y),
        (x, y) => x.is_some().cmp(&y.is_some()),
    };
    match (a, b) {
        (Expr::SelfRef, Expr::SelfRef) => Ordering::Equal,
        (Expr::Attribute(x), Expr::Attribute(y)) => x.cmp(y),
        (Expr::Index(x), Expr::Index(y)) => number(*x).total_cmp(&number(*y)),
        (Expr::Range(x), Expr::Range(y)) => cmp_bound(x.start, y.start)
            .then_with(|| cmp_bound(x.end, y.end))
            .then_with(|| cmp_bound(x.step, y.step)),
        // Other steps never arrive as targets; order them by their text.
        _ => variant(a)
            .cmp(&variant(b))
            .then_with(|| to_path(a).cmp(&to_path(b))),
    }
}

fn variant(expr: &Expr) -> u8 {
    match expr {
        Expr::SelfRef => 0,
        Expr::Attribute(_) => 1,
        Expr::Index(_) => 2,
        Expr::Range(_) => 3,
        Expr::Union(_) => 4,
        Expr::Path(_) => 5,
        Expr::Recursive(_) => 6,
        Expr::Constraint(_) => 7,
    }
}
