//! The `math::` namespace, ported from groq-js 03efc92
//! `src/evaluator/functions/math.ts`: reductions over an array of numbers.
//! Nulls are skipped; any other non-number element, or a non-array argument,
//! makes the result null (`STOP_ITERATOR`, `evaluate.ts:118-124`).

use std::ops::ControlFlow;

use super::{Call, Library};
use crate::Error;
use crate::eval::{Consumer, Evaluator, Flow};
use crate::source::DocumentSource;
use crate::value::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MathFunc {
    Min,
    Max,
    Sum,
    Avg,
}

pub(crate) struct MathLib;

impl Library for MathLib {
    type Func = MathFunc;

    fn call<S: DocumentSource + ?Sized>(
        func: Self::Func,
        call: &Call<'_, '_>,
        ev: &mut Evaluator<'_, S>,
    ) -> Result<Value, Error> {
        let [array] = call.args()?;
        let mut reduction = Reduction::new(func);
        let mut numbers = true;
        // A step per element (SEC-15): the array may be a value built
        // once and reduced per document.
        let mut add = |ev: &mut Evaluator<'_, S>, item: Value| {
            ev.visit(1)?;
            Ok(match item {
                Value::Null => Flow::Continue(()),
                Value::Number(n) => {
                    reduction.add(n);
                    Flow::Continue(())
                }
                Value::Bool(_)
                | Value::String(_)
                | Value::Array(_)
                | Value::Object(_)
                | Value::DateTime(_)
                | Value::Path(_) => {
                    numbers = false;
                    ControlFlow::Break(())
                }
            })
        };
        let is_array = ev.each(array, call.scope, &mut add, Consumer::MayStop)?;
        Ok(if is_array && numbers {
            reduction.finish()
        } else {
            Value::Null
        })
    }
}

/// The running state of one reduction: `O(1)` space, one pass, stopping at
/// the first non-number. Sums add left to right, as groq-js does, so float
/// rounding is the same.
struct Reduction {
    func: MathFunc,
    /// Min/max so far, or the sum.
    acc: Option<f64>,
    count: u64,
}

impl Reduction {
    fn new(func: MathFunc) -> Self {
        Self {
            func,
            acc: None,
            count: 0,
        }
    }

    fn add(&mut self, n: f64) {
        self.count += 1;
        self.acc = Some(match (self.func, self.acc) {
            (MathFunc::Min | MathFunc::Max | MathFunc::Sum | MathFunc::Avg, None) => n,
            // `item < n` / `item > n` (`math.ts:12,24`): ties keep the first.
            (MathFunc::Min, Some(acc)) => {
                if n < acc {
                    n
                } else {
                    acc
                }
            }
            (MathFunc::Max, Some(acc)) => {
                if n > acc {
                    n
                } else {
                    acc
                }
            }
            (MathFunc::Sum | MathFunc::Avg, Some(acc)) => acc + n,
        });
    }

    /// Empty: min/max/avg null, sum 0. Non-finite results are null.
    fn finish(self) -> Value {
        match (self.func, self.acc) {
            (MathFunc::Min | MathFunc::Max | MathFunc::Avg, None) => Value::Null,
            (MathFunc::Sum, None) => Value::Number(0.0),
            (MathFunc::Min | MathFunc::Max | MathFunc::Sum, Some(acc)) => Value::number(acc),
            #[expect(
                clippy::cast_precision_loss,
                reason = "groq-js divides by a JS number count; counts beyond 2^53 cannot occur"
            )]
            (MathFunc::Avg, Some(sum)) => Value::number(sum / self.count as f64),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{MathFunc, Reduction};
    use crate::value::Value;

    fn reduce(func: MathFunc, numbers: &[f64]) -> Value {
        let mut reduction = Reduction::new(func);
        for n in numbers {
            reduction.add(*n);
        }
        reduction.finish()
    }

    #[test]
    fn reductions() {
        assert_eq!(
            reduce(MathFunc::Min, &[3.0, -1.0, 2.0]),
            Value::Number(-1.0)
        );
        assert_eq!(reduce(MathFunc::Max, &[3.0, -1.0, 2.0]), Value::Number(3.0));
        assert_eq!(reduce(MathFunc::Sum, &[0.1, 0.2]), Value::Number(0.1 + 0.2));
        assert_eq!(reduce(MathFunc::Avg, &[1.0, 2.0]), Value::Number(1.5));
    }

    #[test]
    fn empty_and_overflowing_reductions() {
        assert_eq!(reduce(MathFunc::Min, &[]), Value::Null);
        assert_eq!(reduce(MathFunc::Max, &[]), Value::Null);
        assert_eq!(reduce(MathFunc::Avg, &[]), Value::Null);
        assert_eq!(reduce(MathFunc::Sum, &[]), Value::Number(0.0));
        assert_eq!(reduce(MathFunc::Sum, &[f64::MAX, f64::MAX]), Value::Null);
        assert_eq!(reduce(MathFunc::Avg, &[f64::MAX, f64::MAX]), Value::Null);
    }

    #[test]
    fn ties_keep_the_first_like_groq_js() {
        let min = reduce(MathFunc::Min, &[0.0, -0.0]);
        assert!(min.as_number().is_some_and(f64::is_sign_positive));
        let max = reduce(MathFunc::Max, &[-0.0, 0.0]);
        assert!(max.as_number().is_some_and(f64::is_sign_negative));
    }
}
