//! Errors reported by the GROQ engine.

use std::fmt;
use std::ops::Range;

use crate::ir::Arity;

/// Why a query could not be parsed or evaluated.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The query text is not valid GROQ.
    #[error("parse error: {message}")]
    Parse {
        /// Typed classification of syntax errors whose wire wording or span
        /// convention differs from the generic message.
        kind: ParseKind,
        message: String,
        /// Byte range of the offending text in the query.
        span: Range<usize>,
    },
    /// The query is syntactically valid but breaks a rule checked after
    /// parsing: name resolution, arity, call sites, parameter binding.
    #[error("invalid query: {kind}")]
    Validation {
        kind: ValidationKind,
        /// Byte range of the offending text in the query.
        span: Range<usize>,
    },
    /// Parsing or evaluation hit one of the `liberty_core::QueryLimits`,
    /// or evaluation the deadline.
    #[error("limit exceeded: {0}")]
    Limit(LimitExceeded),
    /// The function exists in GROQ but this engine does not evaluate it.
    #[error("unsupported function: {function}")]
    Unsupported {
        /// `namespace::name`.
        function: String,
        /// Byte range of the call in the query.
        span: Range<usize>,
    },
    /// The [`DocumentSource`](crate::DocumentSource) failed.
    #[error("document source: {0}")]
    Source(#[from] crate::SourceError),
    /// A valid query whose evaluation fails, as in groq-js.
    #[error("evaluation error: {kind}")]
    Runtime {
        kind: RuntimeKind,
        /// Byte range of the failing expression in the query.
        span: Range<usize>,
    },
    /// A broken internal invariant: a bug in this engine, never caused by
    /// the query. Report it.
    #[error("internal error: {invariant}")]
    Internal {
        invariant: Invariant,
        /// Byte range of the query text being evaluated when it broke.
        span: Range<usize>,
    },
}

/// What kind of syntax error [`Error::Parse`] hit, so wire layers can render
/// Sanity's exact parse-error texts and positions without scraping strings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParseKind {
    /// Reached end-of-file where an expression was required (e.g. `*[_type == `).
    UnexpectedEofExpectedExpression,
    /// Reached end-of-file before a closing `]` following a bracket expression.
    UnclosedBracket {
        /// Byte offset of the opening `[`.
        open: usize,
    },
    /// Reached end-of-file before a closing `}` following an object body.
    UnclosedObject {
        /// Byte offset of the opening `{`.
        open: usize,
    },
    /// Any other syntax error (described by `Error::Parse::message`).
    Other,
}

/// Why evaluating a valid query failed ([`Error::Runtime`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum RuntimeKind {
    /// A tuple (`(a, b)`, or `a.(b)` outside a `diff::` selector) used as a
    /// value (groq-js `evaluate.ts:647-649`).
    #[error("tuples can not be evaluated")]
    TupleValue,
    /// `boost()` evaluated as a value: inside `score()` but under another
    /// operator (`!boost(…)`), groq-js `global.ts:185-188`.
    #[error("boost() is only valid as a score() argument")]
    BoostAsValue,
}

/// An internal invariant an [`Error::Internal`] reports broken. Each names
/// what lowering or the evaluator guarantees that did not hold.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Invariant {
    /// A call reached evaluation with an argument count lowering rejects.
    #[error("a call has {got} arguments where lowering allows {expected}")]
    ArgumentCount { expected: usize, got: usize },
    /// A parameter or parameter bracket survived binding.
    #[error("a parameter survived binding")]
    UnboundParameter,
    /// A `diff::` selector reached evaluation as a value.
    #[error("a selector was evaluated as a value")]
    SelectorAsValue,
    /// The selector argument of a `diff::`/`delta::` call is not a selector.
    #[error("a selector argument is not a selector")]
    NotASelector,
    /// A function lowering replaces with its own node (`select()`,
    /// `before()`, `after()`) was called.
    #[error("a function lowered to its own node was called")]
    LoweredAway,
    /// A custom function call names no declaration of the query.
    #[error("a custom function call names no declaration")]
    UnknownCustomFunction,
    /// A traversal chain contains a node that is not a traversal step.
    #[error("a traversal chain holds a non-step node")]
    NotATraversalStep,
    /// A number did not format as the decimal digits `round()` expects.
    #[error("a number did not format as decimal digits")]
    NumberFormat(#[source] std::num::ParseFloatError),
    /// A function has no entry in the function table.
    #[error("a function has no table entry")]
    MissingSpec,
    /// A value failed to serialise as JSON for a reason other than the
    /// byte budget (`Value::to_json_bytes`).
    #[error("a value did not serialise as JSON: {0}")]
    JsonSerialisation(String),
}

/// The rule a [`Error::Validation`] breaks. Typed: the wire layer renders
/// the message text a client sees.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ValidationKind {
    /// `ns::f()` where no namespace `ns` exists.
    UnknownNamespace,
    /// A function (or pipe function) name that does not exist.
    UnknownFunction,
    /// A function called with the wrong number of arguments.
    Arity { expected: Arity, got: usize },
    /// `boost()` outside the arguments of `| score(…)`.
    BoostOutsideScore,
    /// `base | score(…)` where `base` is one element or a projection, not a
    /// collection of documents.
    ScoreBaseNotCollection,
    /// A `select()` fallback that is not the last argument.
    SelectFallbackNotLast,
    /// More than one `select()` fallback.
    SelectMultipleFallbacks,
    /// `cond => value` outside `select()` and objects.
    PairOutsideSelect,
    /// `e asc` / `e desc` outside the arguments of `| order(…)`.
    OrderDirectionOutsideOrder,
    /// `[n]` where `n` folds to a number that is not an integer.
    NonIntegerIndex,
    /// A slice bound that does not fold to a number.
    NonConstantSlice,
    /// A slice bound that folds to a number that is not an integer.
    NonIntegerSlice,
    /// A `$parameter` the caller did not bind.
    UndefinedParameter,
    /// A custom function body uses its parameter more than once.
    CustomParamUsedTwice,
    /// A custom function body reaches outside itself with `^`.
    CustomParentEscapes,
    /// A custom function calls itself, directly or indirectly.
    CustomRecursion,
    /// A custom function body that is not a projection of its parameter
    /// (`$p{…}`, `$p->{…}`, `$p[]{…}` or `$p[]->{…}`).
    CustomBodyShape,
    /// A `diff::`/`delta::` selector argument that is not a selector.
    InvalidDiffSelector,
    /// A function that exists only in another [`Mode`](crate::Mode).
    FunctionNotInMode,
    /// An object attribute without a key whose name cannot be derived from
    /// its expression (`{1}`), groq-js `extractPropertyKey`.
    UnnamedObjectAttribute,
}

/// Which evaluation limit was exceeded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LimitExceeded {
    /// More than `limit` evaluation steps.
    Steps { limit: u64 },
    /// More than `limit` values materialised into results.
    OutputSize { limit: u64 },
    /// More than `limit` bytes of built values and text held at once, or
    /// of the result serialised as JSON (`QueryLimits::memory.output`).
    OutputBytes { limit: u64 },
    /// The caller's [`Deadline`](crate::Deadline) expired.
    Deadline,
    /// Custom functions nested deeper than `limit`.
    InlineDepth { limit: u32 },
    /// Inlining custom functions would copy more than `limit` bytes of
    /// function-body source into the query.
    InlineExpansion { limit: u32 },
}

impl fmt::Display for ValidationKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownNamespace => f.write_str("unknown namespace"),
            Self::UnknownFunction => f.write_str("unknown function"),
            Self::Arity { expected, got } => {
                write!(f, "expected {expected} arguments, got {got}")
            }
            Self::BoostOutsideScore => f.write_str("boost() is only allowed inside score()"),
            Self::ScoreBaseNotCollection => {
                f.write_str("score() needs a collection of documents, not an element or projection")
            }
            Self::SelectFallbackNotLast => f.write_str("the select() fallback must come last"),
            Self::SelectMultipleFallbacks => f.write_str("select() takes one fallback"),
            Self::PairOutsideSelect => f.write_str("`=>` is only allowed in select() and objects"),
            Self::OrderDirectionOutsideOrder => f.write_str("asc/desc are only allowed in order()"),
            Self::NonIntegerIndex => f.write_str("array element access must use an integer"),
            Self::NonConstantSlice => f.write_str("slicing must use constant numbers"),
            Self::NonIntegerSlice => f.write_str("slicing must use integer bounds"),
            Self::UndefinedParameter => f.write_str("undefined parameter"),
            Self::CustomParamUsedTwice => {
                f.write_str("a custom function may use its parameter only once")
            }
            Self::CustomParentEscapes => {
                f.write_str("`^` must not reach outside a custom function")
            }
            Self::CustomRecursion => f.write_str("recursive custom function"),
            Self::CustomBodyShape => {
                f.write_str("a custom function body must be a projection of its parameter")
            }
            Self::InvalidDiffSelector => f.write_str("invalid selector"),
            Self::FunctionNotInMode => f.write_str("function not available in this mode"),
            Self::UnnamedObjectAttribute => f.write_str("cannot determine the attribute name"),
        }
    }
}

impl fmt::Display for LimitExceeded {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Steps { limit } => write!(f, "more than {limit} evaluation steps"),
            Self::OutputSize { limit } => write!(f, "more than {limit} result values"),
            Self::OutputBytes { limit } => {
                write!(f, "more than {limit} bytes of values and result text")
            }
            Self::Deadline => f.write_str("deadline expired"),
            Self::InlineDepth { limit } => {
                write!(f, "custom functions nested deeper than {limit}")
            }
            Self::InlineExpansion { limit } => {
                write!(
                    f,
                    "inlined custom functions exceed {limit} bytes of function body"
                )
            }
        }
    }
}

impl Error {
    /// A validation error for the source text at `span`.
    pub(crate) fn validation(kind: ValidationKind, span: crate::syntax::Span) -> Self {
        Self::Validation {
            kind,
            span: span.into(),
        }
    }

    /// A broken internal invariant while handling the text at `span`.
    pub(crate) fn internal(invariant: Invariant, span: crate::syntax::Span) -> Self {
        Self::Internal {
            invariant,
            span: span.into(),
        }
    }
}
