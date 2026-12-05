//! `math::` functions.

use serde_json::json;

use crate::harness::{check, eval};

#[test]
fn math_reductions() {
    check(&[
        ("math::min([3, 1, 2, null])", json!(1)),
        ("math::max([3, 1, 2, null])", json!(3)),
        ("math::sum([1, 2, 3, 4, null])", json!(10)),
        ("math::avg([1, 2, 3, 4, null])", json!(2.5)),
        ("math::min([-3, 0])", json!(-3)),
    ]);
}

#[test]
fn math_empty_and_mismatched_inputs() {
    for f in ["min", "max", "avg"] {
        check(&[
            (&format!("math::{f}([])"), json!(null)),
            (&format!("math::{f}([null])"), json!(null)),
        ]);
    }
    check(&[("math::sum([])", json!(0)), ("math::sum([null])", json!(0))]);
    for f in ["min", "max", "sum", "avg"] {
        for arg in "['hello']; [true]; [[2]]; [{}]; [1, 2, 'x', 3]; 1; '1'; null; {}".split("; ") {
            let query = format!("math::{f}({arg})");
            assert_eq!(eval(&query), json!(null), "{query}");
        }
    }
}
