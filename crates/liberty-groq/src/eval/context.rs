//! What an evaluation may depend on besides the query and the documents.

use std::fmt;
use std::sync::Arc;

use liberty_core::{DatasetScope, Limits, Perspective, QueryLimits};

use crate::Params;
use crate::value::{DateTime, Value};

/// The inputs of one evaluation. The crate reads no clock and does no I/O:
/// time, identity and the deadline come in here.
#[derive(Clone)]
pub struct EvalContext {
    /// `$name` values, bound before evaluation.
    pub params: Params,
    /// `now()` / `dateTime::now()`: one instant per evaluation.
    pub now: DateTime,
    /// `identity()`.
    pub identity: Option<Arc<str>>,
    /// The perspective the [`DocumentSource`](crate::DocumentSource) already
    /// applied to `*`; carried for `sanity::`/`releases::` (groq-js 03efc92
    /// reads no perspective in any function, so none does yet).
    pub perspective: Option<Perspective>,
    /// `before()` in [`Mode::Delta`](crate::Mode::Delta).
    pub before: Option<Value>,
    /// `after()` in [`Mode::Delta`](crate::Mode::Delta).
    pub after: Option<Value>,
    /// `sanity::projectId()` / `sanity::dataset()`.
    pub sanity: Option<SanityScope>,
    /// Evaluation reads `max_steps` and `max_output_values`; the parse-time
    /// fields apply through [`ParseOptions`](crate::ParseOptions).
    pub limits: QueryLimits,
    /// Polled during evaluation; when it expires evaluation fails with
    /// [`LimitExceeded::Deadline`](crate::LimitExceeded::Deadline).
    pub deadline: Option<Arc<dyn Deadline>>,
}

/// The project and dataset a query runs in.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct SanityScope {
    pub project_id: Arc<str>,
    pub dataset: Arc<str>,
}

impl From<&DatasetScope> for SanityScope {
    fn from(scope: &DatasetScope) -> Self {
        Self {
            project_id: Arc::from(scope.project.as_str()),
            dataset: Arc::from(scope.dataset.as_str()),
        }
    }
}

impl Caller {
    /// `identity` (none: anonymous, or no one) in dataset `scope`.
    pub fn in_dataset(scope: &DatasetScope, identity: Option<&str>) -> Self {
        Self {
            identity: identity.map(Arc::from),
            sanity: Some(SanityScope::from(scope)),
        }
    }
}

/// Who evaluates, and where: what `identity()`, `sanity::projectId()` and
/// `sanity::dataset()` read. Every surface (a query, a listener's filter,
/// a mutation's selection, a webhook's rule, a read grant) binds them
/// through [`EvalContext::bound`], so one caller gets one answer
/// everywhere (decision `2026-12-18-one-evaluation-context`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Caller {
    /// The caller's user id; `None`: no one (anonymous, or a webhook).
    pub identity: Option<Arc<str>>,
    /// The dataset evaluated in; `None`: none (compiling, or no dataset).
    pub sanity: Option<SanityScope>,
}

/// A cancellation check, polled every [`Budget`](super::Budget) interval.
/// Every caller's is [`Cutoff`](super::Cutoff); tests poll their own.
pub trait Deadline: Send + Sync {
    /// Whether evaluation must stop now.
    fn expired(&self) -> bool;
}

impl EvalContext {
    /// The one builder of an evaluation's context: `caller`'s identity and
    /// dataset, `params`, `limits`, and `now()` reading `now`. Every surface
    /// builds through here (directly, or per change through
    /// [`DeltaContext::at`](crate::DeltaContext::at)), so no surface leaves
    /// out a fact another binds. O(1) besides moving `params`.
    pub fn bound(caller: &Caller, params: Params, limits: QueryLimits, now: DateTime) -> Self {
        Self {
            params,
            identity: caller.identity.clone(),
            sanity: caller.sanity.clone(),
            limits,
            ..Self::new(now)
        }
    }

    /// A context at `now` with no parameters, no identity and the default
    /// limits (`liberty_core::Limits::DEFAULT.query`).
    pub fn new(now: DateTime) -> Self {
        Self {
            params: Params::new(),
            now,
            identity: None,
            perspective: None,
            before: None,
            after: None,
            sanity: None,
            limits: Limits::DEFAULT.query,
            deadline: None,
        }
    }
}

impl fmt::Debug for EvalContext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EvalContext")
            .field("params", &self.params)
            .field("now", &self.now)
            .field("identity", &self.identity)
            .field("perspective", &self.perspective)
            .field("before", &self.before)
            .field("after", &self.after)
            .field("sanity", &self.sanity)
            .field("limits", &self.limits)
            .field("deadline", &self.deadline.is_some())
            .finish()
    }
}
