//! [`DeltaContext`]: the one builder of a change's evaluation context.

use std::sync::Arc;

use liberty_core::QueryLimits;

use crate::eval::{Caller, Deadline, EvalContext};
use crate::query::Params;
use crate::value::{DateTime, Value};

/// What a delta test reads besides the change: its caller, parameters,
/// limits and deadline. Built once per filter or rule run;
/// [`DeltaContext::at`] makes each change's context.
#[derive(Clone)]
pub struct DeltaContext {
    /// Who tests and in which dataset: a listener's caller, or a
    /// webhook's dataset with no one.
    pub caller: Caller,
    /// `$name` values.
    pub params: Params,
    /// The limits each test runs under.
    pub limits: QueryLimits,
    /// Polled during each test (none: bounded by `limits` alone).
    pub deadline: Option<Arc<dyn Deadline>>,
}

impl DeltaContext {
    /// No caller, no parameters and no deadline, under `limits`.
    pub fn new(limits: QueryLimits) -> Self {
        Self {
            caller: Caller::default(),
            params: Params::new(),
            limits,
            deadline: None,
        }
    }

    /// The context of one change ([`EvalContext::bound`]): `now()` reads
    /// `now` (the transaction's commit time), `before()` and `after()` the
    /// sides the caller may see. O(1) besides cloning the parameters and
    /// the sides.
    pub fn at(&self, now: DateTime, before: Option<&Value>, after: Option<&Value>) -> EvalContext {
        EvalContext {
            deadline: self.deadline.clone(),
            before: before.cloned(),
            after: after.cloned(),
            ..EvalContext::bound(&self.caller, self.params.clone(), self.limits, now)
        }
    }

    /// The context a filter or rule compiles and is probed under: its
    /// caller, no change, and a clock nothing reads (pushdown takes
    /// constants only, and `now()` is never folded).
    pub fn compiling(&self) -> EvalContext {
        self.at(DateTime::EPOCH, None, None)
    }
}

impl std::fmt::Debug for DeltaContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DeltaContext")
            .field("caller", &self.caller)
            .field("params", &self.params)
            .field("limits", &self.limits)
            .field("deadline", &self.deadline.is_some())
            .finish()
    }
}
