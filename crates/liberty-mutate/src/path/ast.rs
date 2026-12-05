//! The syntax tree of mutator paths.

use liberty_value::{Array, Str, Value};

use crate::error::Span;
use crate::jsnum;

/// A parsed mutator path, such as `body[_key=="a1"].children[0].text`.
#[derive(Debug, Clone, PartialEq)]
pub struct Path {
    pub(crate) source: Str,
    pub(crate) expr: Expr,
    pub(crate) trailing: Option<Span>,
}

impl Path {
    /// The path as it was written.
    pub fn source(&self) -> &str {
        &self.source
    }

    /// The root of the syntax tree.
    pub fn expr(&self) -> &Expr {
        &self.expr
    }

    /// The steps in order, borrowing even a single step without a wrapper.
    pub(crate) fn steps(&self) -> &[Expr] {
        match self.expr() {
            Expr::Path(nodes) => nodes,
            single => std::slice::from_ref(single),
        }
    }

    /// Where input the parser ignored begins: text after a complete path
    /// (`a b` parses as `a`, as in `@sanity/mutator`).
    pub fn trailing(&self) -> Option<Span> {
        self.trailing
    }

    /// The error [`crate::Semantics::ContentLake`] reports for ignored
    /// trailing input, if there is any.
    pub(crate) fn trailing_error(&self) -> Option<crate::Error> {
        self.trailing.map(|span| crate::Error::PathSyntax {
            path: self.source.to_string(),
            span,
            message: "unexpected input after the path".to_owned(),
        })
    }
}

/// A node of a mutator path.
#[derive(Debug, Clone, PartialEq)]
pub enum Expr {
    /// An attribute name: `title`, `['my-field']`.
    Attribute(Str),
    /// The current value: `@` (or `$`).
    SelfRef,
    /// An array index: `[3]`, `[-1]` (negative counts from the end).
    Index(f64),
    /// An array slice: `[1:4]`, `[2:]`, `[-3:-1]`.
    Range(Range),
    /// A bracketed, comma-separated list of alternatives: `[a,b]`, `[0,2]`.
    Union(Vec<Expr>),
    /// A sequence of steps: `a.b[0]`.
    Path(Vec<Expr>),
    /// Recursive descent: `..title` matches `title` at any depth.
    Recursive(Box<Expr>),
    /// A filter: `[_key=="a1"]`, `[@ > 5]`, `[asset._ref?]`.
    Constraint(Constraint),
}

/// An array slice. Missing bounds default to the start and the end.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Range {
    /// First index (inclusive).
    pub start: Option<f64>,
    /// Last index (exclusive).
    pub end: Option<f64>,
    /// Step; only its sign is honoured, as in `@sanity/mutator`.
    pub step: Option<f64>,
}

/// A filter on array elements (or on the current value).
#[derive(Debug, Clone, PartialEq)]
pub struct Constraint {
    /// What is tested.
    pub lhs: ConstraintTarget,
    /// The test.
    pub test: Test,
}

/// The left-hand side of a filter.
#[derive(Debug, Clone, PartialEq)]
pub enum ConstraintTarget {
    /// `@`: the value itself.
    SelfRef,
    /// `name`
    Attribute(Str),
    /// `asset._ref`: a dotted attribute chain (two or more names).
    Path(Vec<Str>),
}

/// The test of a filter.
#[derive(Debug, Clone, PartialEq)]
pub enum Test {
    /// `[name?]`: the attribute exists and is a primitive.
    Exists,
    /// `[name == "x"]` and the other comparisons.
    Compare(Comparator, Literal),
}

/// A comparison operator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Comparator {
    /// `==` (strict equality)
    Eq,
    /// `!=`
    Neq,
    /// `<`
    Lt,
    /// `<=`
    Lte,
    /// `>`
    Gt,
    /// `>=`
    Gte,
}

impl Comparator {
    /// The operator as written.
    pub fn symbol(self) -> &'static str {
        match self {
            Self::Eq => "==",
            Self::Neq => "!=",
            Self::Lt => "<",
            Self::Lte => "<=",
            Self::Gt => ">",
            Self::Gte => ">=",
        }
    }

    pub(crate) fn from_symbol(symbol: &str) -> Option<Self> {
        Some(match symbol {
            "==" => Self::Eq,
            "!=" => Self::Neq,
            "<" => Self::Lt,
            "<=" => Self::Lte,
            ">" => Self::Gt,
            ">=" => Self::Gte,
            _ => return None,
        })
    }
}

/// A literal on the right-hand side of a comparison.
#[derive(Debug, Clone, PartialEq)]
pub enum Literal {
    /// `"text"`
    String(Str),
    /// `12`, `-1.5`
    Number(f64),
    /// `true`, `false`
    Boolean(bool),
}

/// Whether a patch path expression only targets top-level document attributes
/// other than `_system` and `_id` (preserving sub-paths such as `body..text`,
/// while blocking root-level `..bundleId`, `..delete`, `..variants`, and
/// `[_type=="post"]._system`).
pub fn is_mutable_document_expr(expr: &Expr) -> bool {
    match expr {
        Expr::Attribute(name) => !matches!(name.as_str(), "_system" | "_id"),
        Expr::Path(nodes) => match nodes.as_slice() {
            [only] => is_mutable_document_expr(only),
            [Expr::Attribute(root), ..] => !matches!(root.as_str(), "_system" | "_id"),
            _ => false,
        },
        Expr::Union(nodes) => !nodes.is_empty() && nodes.iter().all(is_mutable_document_expr),
        Expr::SelfRef
        | Expr::Index(_)
        | Expr::Range(_)
        | Expr::Recursive(_)
        | Expr::Constraint(_) => false,
    }
}

impl Expr {
    /// The node in `@sanity/mutator`'s JSON AST shape (as its parser tests
    /// spell it).
    pub fn to_json(&self) -> Value {
        match self {
            Self::Attribute(name) => attribute_json(name),
            Self::SelfRef => self_json(),
            Self::Index(value) => node([("type", text("index")), ("value", number(*value))]),
            Self::Range(range) => {
                let bound = |n: Option<f64>| n.map_or(Value::Null, number);
                let mut entries = vec![
                    ("type", text("range")),
                    ("start", bound(range.start)),
                    ("end", bound(range.end)),
                ];
                if let Some(step) = range.step {
                    entries.push(("step", number(step)));
                }
                node(entries)
            }
            Self::Union(nodes) => node([("type", text("union")), ("nodes", nodes_json(nodes))]),
            Self::Path(nodes) => node([("type", text("path")), ("nodes", nodes_json(nodes))]),
            Self::Recursive(term) => node([("type", text("recursive")), ("term", term.to_json())]),
            Self::Constraint(constraint) => constraint_json(constraint),
        }
    }
}

/// An object with `entries` in order (the JSON shapes of the upstream
/// parser and tokenizer tests).
pub(crate) fn node<'k>(entries: impl IntoIterator<Item = (&'k str, Value)>) -> Value {
    Value::Object(
        entries
            .into_iter()
            .map(|(k, v)| (Str::from(k), v))
            .collect(),
    )
}

pub(crate) fn text(value: &str) -> Value {
    Value::String(Str::from(value))
}

pub(crate) fn number(value: f64) -> Value {
    jsnum::to_value(value)
}

fn attribute_json(name: &str) -> Value {
    node([("type", text("attribute")), ("name", text(name))])
}

fn self_json() -> Value {
    node([("type", text("alias")), ("target", text("self"))])
}

fn nodes_json(nodes: &[Expr]) -> Value {
    Value::Array(nodes.iter().map(Expr::to_json).collect::<Array>())
}

fn constraint_json(constraint: &Constraint) -> Value {
    let lhs = match &constraint.lhs {
        ConstraintTarget::SelfRef => self_json(),
        ConstraintTarget::Attribute(name) => attribute_json(name),
        ConstraintTarget::Path(names) => node([
            ("type", text("path")),
            (
                "nodes",
                Value::Array(names.iter().map(|n| attribute_json(n)).collect()),
            ),
        ]),
    };
    let head = |operator: &str| {
        [
            ("type", text("constraint")),
            ("operator", text(operator)),
            ("lhs", lhs),
        ]
    };
    match &constraint.test {
        Test::Exists => node(head("?")),
        Test::Compare(op, literal) => {
            let rhs = match literal {
                Literal::String(value) => node([("type", text("string")), ("value", text(value))]),
                Literal::Number(value) => {
                    node([("type", text("number")), ("value", number(*value))])
                }
                Literal::Boolean(value) => {
                    node([("type", text("boolean")), ("value", Value::Bool(*value))])
                }
            };
            node(head(op.symbol()).into_iter().chain([("rhs", rhs)]))
        }
    }
}
