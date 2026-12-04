//! The expression walker: one surface node → one IR node, delegating
//! traversals, calls, operators and objects.

use super::LexicalScope;
use super::binary::binary;
use crate::functions::GlobalFunc;
use crate::ir::{ArrayItem, Func, Ir, Node, NodeKind, ParamSlot};
use crate::lower::bind::finalize_params;
use crate::lower::fold::FoldPass;
use crate::lower::{call, custom, hoist, traversal};
use crate::semantics::{RangeEnd, UnaryOp};
use crate::syntax::Span;
use crate::syntax::ast::{self, ArrayElement, Expr, ExprKind};
use crate::value::{Key, Value};

use crate::{
    Error, GroqVersion, Indexing, InlineLimits, Mode, ParseOptions, Sharing, ValidationKind,
};

/// The parameter legacy GROQ defines when the caller does not: the
/// caller's identity.
const IDENTITY_PARAM: &str = "identity";

/// Lowers a whole query: its body, with `decls` available to calls. Folds
/// constants on `folding` (the caller's budget and deadline), then hoists
/// what does not change per element (`hoist`), once at the end.
pub(crate) fn lower(
    program: &ast::Program,
    options: &ParseOptions,
    folding: &mut FoldPass<'_>,
) -> Result<Ir, Error> {
    custom::validate(&program.decls, options)?;
    let mut lowerer = Lowerer::new(options, &program.decls);
    let mut root = lowerer.expr(&program.body)?;
    folding.fold(&mut root);
    let hoisting = hoist::Hoisting {
        share: options.sharing == Sharing::On,
        index: options.indexing == Indexing::On,
    };
    if hoisting.share || hoisting.index {
        hoist::hoist(&mut root, hoisting);
    }
    let mut ir = Ir {
        root,
        params: lowerer.params.into(),
        param_keys: lowerer.param_keys.into(),
        param_defaults: lowerer.param_defaults.into(),
        direct_params: false,
    };
    finalize_params(&mut ir);
    Ok(ir)
}

/// [`lower`] with folding under the default limits, for tests.
#[cfg(test)]
pub(crate) fn lower_default(program: &ast::Program, options: &ParseOptions) -> Result<Ir, Error> {
    let folding = crate::lower::Folding::new(liberty_core::Limits::DEFAULT.query, None);
    lower(program, options, &mut folding.start())
}

/// The state of one lowering pass.
pub(crate) struct Lowerer<'a> {
    pub(crate) mode: Mode,
    /// The dialect whose rules lowering picks (once per node, never per
    /// document).
    pub(crate) version: GroqVersion,
    /// The caller's parse-time bounds.
    pub(crate) limits: InlineLimits,
    /// The query's custom function declarations.
    pub(crate) decls: &'a [ast::FuncDecl],
    /// Inside the arguments of `| score(…)`, where `boost()` is allowed.
    pub(crate) in_score: bool,
    /// The filters and projections around the expression being lowered,
    /// innermost last: legacy GROQ resolves `^` and composes traversals
    /// from them.
    pub(crate) scopes: Vec<LexicalScope>,
    /// Custom function inlining state (M1b Task 5).
    pub(crate) inlining: custom::Inlining,
    /// Every parameter name used, once each, in first-use order.
    params: Vec<ParamSlot>,
    /// See `Ir::param_keys`.
    pub(super) param_keys: Vec<(Node, Span)>,
    /// See `Ir::param_defaults`.
    param_defaults: Vec<(Box<str>, Node)>,
}

impl<'a> Lowerer<'a> {
    pub(crate) fn new(options: &ParseOptions, decls: &'a [ast::FuncDecl]) -> Self {
        Self {
            mode: options.mode,
            version: options.version,
            limits: options.inline,
            decls,
            in_score: false,
            scopes: Vec::new(),
            inlining: custom::Inlining::default(),
            params: Vec::new(),
            param_keys: Vec::new(),
            param_defaults: Vec::new(),
        }
    }

    pub(crate) fn expr(&mut self, expr: &Expr) -> Result<Node, Error> {
        let span = expr.span;
        let kind = match &expr.kind {
            ExprKind::Null => NodeKind::Const(Value::Null),
            ExprKind::Bool(b) => NodeKind::Const(Value::Bool(*b)),
            ExprKind::Number(n) => NodeKind::Const(Value::number(*n)),
            ExprKind::Str(text) => NodeKind::Const(Value::string(&**text)),
            ExprKind::Array(elements) => NodeKind::Array(self.array(elements)?),
            ExprKind::Object(entries) => NodeKind::Object(self.object(entries)?),
            ExprKind::Everything => NodeKind::Everything,
            ExprKind::This => NodeKind::This,
            ExprKind::Parent(n) => self.parent(*n),
            ExprKind::Param(name) => return self.param(name, span),
            ExprKind::ThisAttr(name) => NodeKind::AttributeAccess {
                base: Box::new(Node::new(NodeKind::This, span)),
                key: Key::from(&**name),
            },
            ExprKind::Group(inner) => return self.expr(inner),
            ExprKind::Call(func_call) => return call::call(self, func_call),
            ExprKind::PipeCall { base, call } => return call::pipe(self, base, call),
            ExprKind::Unary { op, operand } => self.unary(*op, operand)?,
            ExprKind::Binary { op, lhs, rhs } => {
                let lhs = Box::new(self.expr(lhs)?);
                binary(self.version, *op, lhs, Box::new(self.expr(rhs)?))
            }
            ExprKind::InRange { base, range } => self.in_range(base, range)?,
            ExprKind::Order { .. } => {
                return Err(Error::validation(
                    ValidationKind::OrderDirectionOutsideOrder,
                    span,
                ));
            }
            ExprKind::Pair { cond, value } if self.version == GroqVersion::Legacy => {
                return self.pair(cond, value, span);
            }
            ExprKind::Pair { .. } => {
                return Err(Error::validation(ValidationKind::PairOutsideSelect, span));
            }
            // Selector syntax outside a `diff::` selector fails only when
            // evaluated (groq-js `evaluate.ts:647-649`).
            ExprKind::Tuple(members) => NodeKind::Tuple(self.exprs(members)?),
            ExprKind::Nested { base, selector } => {
                NodeKind::Tuple(Box::new([self.expr(base)?, self.expr(selector)?]))
            }
            ExprKind::Attr { .. }
            | ExprKind::ArrayTraversal(_)
            | ExprKind::Bracket { .. }
            | ExprKind::Slice { .. }
            | ExprKind::Projection { .. }
            | ExprKind::Deref { .. } => return traversal::lower(self, expr),
        };
        Ok(Node::new(kind, span))
    }

    /// `+e`, `-e`, `!e`.
    fn unary(&mut self, op: ast::UnaryOp, operand: &Expr) -> Result<NodeKind, Error> {
        let operand = Box::new(self.expr(operand)?);
        Ok(match op {
            ast::UnaryOp::Pos => NodeKind::Unary(UnaryOp::Plus, operand),
            ast::UnaryOp::Neg => NodeKind::Unary(UnaryOp::Negate, operand),
            ast::UnaryOp::Not => NodeKind::Not(operand),
        })
    }

    /// `base in lo..hi` (inclusive) or `base in lo...hi` (exclusive).
    fn in_range(&mut self, base: &Expr, range: &ast::Range) -> Result<NodeKind, Error> {
        Ok(NodeKind::InRange {
            base: Box::new(self.expr(base)?),
            lo: Box::new(self.expr(&range.lo)?),
            hi: Box::new(self.expr(&range.hi)?),
            end: if range.inclusive {
                RangeEnd::Inclusive
            } else {
                RangeEnd::Exclusive
            },
        })
    }

    /// Each of `exprs`, in order.
    pub(crate) fn exprs(&mut self, exprs: &[Expr]) -> Result<Box<[Node]>, Error> {
        exprs.iter().map(|expr| self.expr(expr)).collect()
    }

    /// The elements of an array literal.
    pub(crate) fn array(&mut self, elements: &[ArrayElement]) -> Result<Box<[ArrayItem]>, Error> {
        elements
            .iter()
            .map(|element| {
                Ok(ArrayItem {
                    value: self.expr(&element.value)?,
                    splat: element.splat,
                })
            })
            .collect()
    }

    /// Legacy `a => b` outside `select()`: the array `[a, b]`; a chain
    /// `a => b => c` nests to the left (`[[a, b], c]`).
    fn pair(&mut self, cond: &Expr, value: &Expr, span: Span) -> Result<Node, Error> {
        let mut pair = self.expr(cond)?;
        let mut next = value;
        loop {
            let (item, rest) = match &next.kind {
                ExprKind::Pair { cond, value } => (&**cond, Some(&**value)),
                _ => (next, None),
            };
            let items = [pair, self.expr(item)?].map(|value| ArrayItem {
                value,
                splat: false,
            });
            pair = Node::new(NodeKind::Array(Box::new(items)), span);
            match rest {
                Some(rest) => next = rest,
                None => return Ok(pair),
            }
        }
    }

    /// `$name`: a custom function's argument while inlining, else a query
    /// parameter recorded for `bind`.
    fn param(&mut self, name: &str, span: Span) -> Result<Node, Error> {
        if let Some(inlined) = custom::parameter(self, name, span) {
            return inlined;
        }
        let slot = if let Some(index) = self.params.iter().position(|known| &*known.name == name) {
            index
        } else {
            let index = self.params.len();
            self.params.push(ParamSlot::new(name.into(), span));
            if self.version == GroqVersion::Legacy && name == IDENTITY_PARAM {
                let identity = NodeKind::Call {
                    func: Func::Global(GlobalFunc::Identity),
                    args: Box::new([]),
                    prepared: None,
                };
                self.param_defaults
                    .push((name.into(), Node::new(identity, span)));
            }
            index
        };
        Ok(Node::new(NodeKind::Param(slot), span))
    }
}
