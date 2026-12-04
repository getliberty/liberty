//! The evaluation IR: traversal composed into `Map`/`FlatMap`/`Filter`/…,
//! functions resolved, constants folded.

use std::sync::Arc;

use super::dialect::{NestedElement, NonObject, NullAttribute};
use super::probe::Probe;
use super::reads::ParamSlot;
use super::selector::Selector;
use super::spec::Func;
use crate::functions::Prepared;
use crate::pipe::{PipeArg, PipeFunc};
use crate::semantics::{MatchPattern, MatchRules, Operator, RangeEnd, UnaryOp};
use crate::source::AttrPath;
use crate::syntax::Span;
use crate::value::{Key, Value};

/// A lowered query: its root expression and the parameter slots it uses
/// (each once), which `bind` resolves.
#[derive(Clone, Debug)]
pub(crate) struct Ir {
    pub(crate) root: Node,
    pub(crate) params: Box<[ParamSlot]>,
    /// Implicit object keys derived through a bracket whose kind depends on
    /// a parameter (`{a[$p]}`): the bracket's index and the entry's span.
    /// A string index makes the entry an attribute access, which names
    /// nothing (groq-js `extractPropertyKey`); `bind` checks it.
    pub(crate) param_keys: Box<[(Node, Span)]>,
    /// What a parameter the caller does not supply evaluates to, instead
    /// of being an error: legacy GROQ's `$identity` is `identity()`.
    pub(crate) param_defaults: Box<[(Box<str>, Node)]>,
    /// When `true`, an evaluation with all live parameters supplied can run
    /// directly against `&Ir` with a borrowed `BoundParams` table without
    /// cloning or refolding the IR tree (`groq/bind-clones-ir`).
    pub(crate) direct_params: bool,
}

/// An expression and the source text it came from.
#[derive(Clone, Debug)]
pub(crate) struct Node {
    pub(crate) kind: NodeKind,
    pub(crate) span: Span,
}

/// What `before()` / `after()` read in delta mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ContextKey {
    Before,
    After,
}

/// One element of an array literal; `...value` when `splat`.
#[derive(Clone, Debug)]
pub(crate) struct ArrayItem {
    pub(crate) value: Node,
    pub(crate) splat: bool,
}

/// One entry of an object literal or projection.
#[derive(Clone, Debug)]
pub(crate) enum ObjectItem {
    /// `"key": value`, or an implicit key derived from the expression.
    Attribute {
        key: Key,
        value: Node,
        nulls: NullAttribute,
    },
    /// `...value` (`...` alone splats `@`).
    Splat(Node),
    /// `cond => value`.
    ConditionalSplat { cond: Node, value: Node },
}

#[derive(Clone, Debug)]
pub(crate) enum NodeKind {
    Const(Value),
    /// Index into `Ir::params` / `BoundParams`.
    Param(usize),
    This,
    Parent(u32),
    Everything,
    Context(ContextKey),
    Array(Box<[ArrayItem]>),
    Object(Box<[ObjectItem]>),
    Unary(UnaryOp, Box<Node>),
    Binary(Operator, Box<Node>, Box<Node>),
    And(Box<Node>, Box<Node>),
    Or(Box<Node>, Box<Node>),
    Not(Box<Node>),
    InRange {
        base: Box<Node>,
        lo: Box<Node>,
        hi: Box<Node>,
        end: RangeEnd,
    },
    /// `compiled` is set once `pattern` is constant (at lowering or bind),
    /// under `rules`.
    Match {
        text: Box<Node>,
        pattern: Box<Node>,
        compiled: Option<MatchPattern>,
        rules: MatchRules,
    },
    Call {
        func: Func,
        args: Box<[Node]>,
        /// Work on the constant arguments done once at lowering
        /// (`lower::fold`, `functions::prepare`), reused per evaluation.
        prepared: Option<Arc<Prepared>>,
    },
    Select {
        alternatives: Box<[(Node, Node)]>,
        fallback: Option<Box<Node>>,
    },
    Pipe {
        base: Box<Node>,
        func: PipeFunc,
        args: Box<[PipeArg]>,
    },
    AttributeAccess {
        base: Box<Node>,
        key: Key,
    },
    ElementAccess {
        base: Box<Node>,
        index: i64,
        nested: NestedElement,
    },
    /// `end` is exclusive and normalised.
    Slice {
        base: Box<Node>,
        start: i64,
        end: i64,
    },
    Filter {
        base: Box<Node>,
        predicate: Box<Node>,
    },
    Deref {
        base: Box<Node>,
    },
    ArrayCoerce(Box<Node>),
    Map {
        base: Box<Node>,
        body: Box<Node>,
        /// Deduplicated plain paths of `@` unconditionally dereferenced by
        /// `body`, precomputed once at lowering (`ir::deref_paths`).
        deref_paths: Arc<[AttrPath]>,
    },
    FlatMap {
        base: Box<Node>,
        body: Box<Node>,
    },
    Projection {
        base: Box<Node>,
        object: Box<[ObjectItem]>,
        non_object: NonObject,
    },
    /// A bracket whose content is a parameter: classified by `bind`.
    ParamBracket {
        base: Box<Node>,
        index: Box<Node>,
    },
    /// A `diff::` selector argument.
    Selector(Selector),
    /// `(a, b)` or `a.(b)` outside a `diff::` selector: valid syntax that
    /// fails when evaluated (groq-js `evaluate.ts:647-649`).
    Tuple(Box<[Node]>),
    /// An uncorrelated subquery (it reads no scope) inside a per-element
    /// context: evaluated once per evaluation, at first use, and reused
    /// (`lower::hoist`). `slot` indexes the evaluator's cache.
    Shared {
        slot: usize,
        node: Box<Node>,
    },
    /// A filter predicate's subexpression that reads `^` but no `@`:
    /// evaluated once per filter evaluation, at first use, and reused
    /// (`lower::hoist`, `eval::join`). `slot` indexes the cells.
    Invariant {
        slot: usize,
        node: Box<Node>,
    },
    /// `*[predicate]` evaluated per element of an enclosing traversal,
    /// planned as a hash join (`probe`, `eval::join`); the plan holds the
    /// predicate's conjuncts. `slot` indexes what the evaluation built for
    /// it.
    Indexed {
        slot: usize,
        probe: Box<Probe>,
    },
}

/// One match arm's pattern over [`NodeKind`]: the patterns it is given and
/// the kinds of each family it names, as one flat or-pattern (a nested one
/// trips clippy's `unnested_or_patterns`). The families:
///
/// - `operators`: the pure operators, whose value is a function of their
///   children's values alone, each child evaluated once in the node's own
///   scope (literals, `!`, arithmetic and comparison, `&&`, `||`,
///   `in a..b`, `match`, `select()`). Such a node reads no scope, source or
///   clock itself, streams nothing and is not a traversal step.
/// - `steps`: the traversal steps a chain lowers to (`base.key`, `base[n]`,
///   `base[a..b]`, `base[pred]`, `base[]`, `base.body` per element,
///   `base{…}`). Each applies to the value of its `base` and evaluates its
///   other children against that value or its elements; it reads no source
///   itself (unlike `Deref` and `Indexed`).
/// - `computed`: every kind that is not a traversal link (`@`, the steps,
///   `->`, the indexed scan), a document scan (`*`) or a reuse wrapper
///   (`Shared`, `Invariant`): the operators, constants, parameters, `^`,
///   context reads, calls, pipes, `$param[…]`, selectors and tuples.
/// - `unchained`: the kinds that are never a link of a traversal chain
///   rooted at `@` (`lower::traversal`): `computed`, `*` and the reuse
///   wrappers. A traversal evaluates them in the visible scope; they never
///   see a chain's `this`.
/// - `whole`: the kinds evaluated to their whole value at once, never
///   streamed element by element (`eval::stream` evaluates them and walks
///   the array they give): `computed`, `@` and `->`.
///
/// Every exhaustive match that treats a family alike names it, so a new
/// kind joins all of those arms at once; a site that tells members apart
/// lists them itself (rustc rejects an alternative an earlier arm took).
macro_rules! node_kinds {
    (@ [$($arm:tt)*]) => { $($arm)* };
    (@ [$($arm:tt)*] operators $(, $($rest:tt)*)?) => {
        $crate::ir::node_kinds!(@ [$($arm)*
            | $crate::ir::NodeKind::Array(_)
            | $crate::ir::NodeKind::Object(_)
            | $crate::ir::NodeKind::Unary(..)
            | $crate::ir::NodeKind::Binary(..)
            | $crate::ir::NodeKind::And(..)
            | $crate::ir::NodeKind::Or(..)
            | $crate::ir::NodeKind::Not(_)
            | $crate::ir::NodeKind::InRange { .. }
            | $crate::ir::NodeKind::Match { .. }
            | $crate::ir::NodeKind::Select { .. }
        ] $($($rest)*)?)
    };
    (@ [$($arm:tt)*] steps $(, $($rest:tt)*)?) => {
        $crate::ir::node_kinds!(@ [$($arm)*
            | $crate::ir::NodeKind::AttributeAccess { .. }
            | $crate::ir::NodeKind::ElementAccess { .. }
            | $crate::ir::NodeKind::Slice { .. }
            | $crate::ir::NodeKind::Filter { .. }
            | $crate::ir::NodeKind::ArrayCoerce(_)
            | $crate::ir::NodeKind::Map { .. }
            | $crate::ir::NodeKind::FlatMap { .. }
            | $crate::ir::NodeKind::Projection { .. }
        ] $($($rest)*)?)
    };
    (@ [$($arm:tt)*] computed $(, $($rest:tt)*)?) => {
        $crate::ir::node_kinds!(@ [$($arm)*
            | $crate::ir::NodeKind::Const(_)
            | $crate::ir::NodeKind::Param(_)
            | $crate::ir::NodeKind::Parent(_)
            | $crate::ir::NodeKind::Context(_)
            | $crate::ir::NodeKind::Call { .. }
            | $crate::ir::NodeKind::Pipe { .. }
            | $crate::ir::NodeKind::ParamBracket { .. }
            | $crate::ir::NodeKind::Selector(_)
            | $crate::ir::NodeKind::Tuple(_)
        ] operators $(, $($rest)*)?)
    };
    (@ [$($arm:tt)*] unchained $(, $($rest:tt)*)?) => {
        $crate::ir::node_kinds!(@ [$($arm)*
            | $crate::ir::NodeKind::Everything
            | $crate::ir::NodeKind::Shared { .. }
            | $crate::ir::NodeKind::Invariant { .. }
        ] computed $(, $($rest)*)?)
    };
    (@ [$($arm:tt)*] whole $(, $($rest:tt)*)?) => {
        $crate::ir::node_kinds!(@ [$($arm)*
            | $crate::ir::NodeKind::This
            | $crate::ir::NodeKind::Deref { .. }
        ] computed $(, $($rest)*)?)
    };
    (@ [$($arm:tt)*] $family:ident $(, $($rest:tt)*)?) => {
        compile_error!(concat!("node_kinds!: no family `", stringify!($family), "`"))
    };
    (@ [$($arm:tt)*] $kind:pat_param $(, $($rest:tt)*)?) => {
        $crate::ir::node_kinds!(@ [$($arm)* | $kind] $($($rest)*)?)
    };
    ($($input:tt)*) => { $crate::ir::node_kinds!(@ [] $($input)*) };
}
pub(crate) use node_kinds;

impl Node {
    pub(crate) const fn new(kind: NodeKind, span: Span) -> Self {
        Self { kind, span }
    }

    /// The constant this node folded to, if it did.
    pub(crate) fn as_const(&self) -> Option<&Value> {
        if let NodeKind::Const(value) = &self.kind {
            Some(value)
        } else {
            None
        }
    }
}
