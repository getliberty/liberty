//! Pushdown constraints and their reference semantics.
//!
//! Each leaf means exactly the GROQ expression it came from, evaluated with
//! the crate's own operator semantics, so `Constraint::matches` is the oracle
//! a pushed-down source is tested against.

use std::sync::Arc;

use super::AttrPath;
use crate::functions::references_any;
use crate::semantics::{BinaryOp, LogicOp, UnaryOp, binary, equal, logical, unary};
use crate::value::{PathPattern, Value};

/// The attribute [`Constraint::IdIn`] and [`Constraint::IdMatches`] test.
pub(crate) const ID_ATTRIBUTE: &str = "_id";
/// The attribute [`Constraint::TypeIn`] tests.
pub(crate) const TYPE_ATTRIBUTE: &str = "_type";

/// One filter condition a source may apply.
#[derive(Clone, Debug, PartialEq)]
pub enum Constraint {
    /// `_type in [...]`.
    TypeIn(Vec<Arc<str>>),
    /// `_id in [...]`.
    IdIn(Vec<Arc<str>>),
    /// `_id in path(…)`.
    IdMatches(Arc<PathPattern>),
    /// `path op value`.
    Compare {
        path: AttrPath,
        op: CompareOp,
        value: Scalar,
    },
    /// `defined(path)`.
    Defined(AttrPath),
    /// `references([...])`.
    References(Vec<Arc<str>>),
    Not(Box<Constraint>),
    And(Vec<Constraint>),
    Or(Vec<Constraint>),
}

/// A comparison operator of [`Constraint::Compare`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompareOp {
    Eq,
    NotEq,
    Lt,
    LtEq,
    Gt,
    GtEq,
}

/// A constant operand (parameters are already bound).
#[derive(Clone, Debug, PartialEq)]
pub enum Scalar {
    Null,
    Bool(bool),
    Number(f64),
    String(Arc<str>),
}

impl Constraint {
    /// Whether the GROQ expression this constraint stands for is `true` for
    /// `doc` (null and false both reject, as in a filter).
    pub fn matches(&self, doc: &Value) -> bool {
        self.truth(doc) == Value::Bool(true)
    }

    /// Sound type-only check: `false` only when a document whose `_type`
    /// is `type_name` can never match, whatever its other attributes.
    /// O(size of the constraint).
    pub fn may_match_type(&self, type_name: &str) -> bool {
        match self {
            Self::TypeIn(names) => names.iter().any(|name| name.as_ref() == type_name),
            Self::Compare {
                path,
                op: CompareOp::Eq,
                value: Scalar::String(name),
            } if path.is_single(TYPE_ATTRIBUTE) => name.as_ref() == type_name,
            Self::And(parts) => parts.iter().all(|part| part.may_match_type(type_name)),
            Self::Or(parts) => parts.iter().any(|part| part.may_match_type(type_name)),
            Self::IdIn(_)
            | Self::IdMatches(_)
            | Self::Compare { .. }
            | Self::Defined(_)
            | Self::References(_)
            | Self::Not(_) => true,
        }
    }

    /// Whether this constraint is statically unsatisfiable for every document
    /// (empty `Or`, `And` containing one, or `Not` of a tautology).
    pub fn is_always_false(&self) -> bool {
        match self {
            Self::Or(parts) => parts.iter().all(Self::is_always_false),
            Self::And(parts) => parts.iter().any(Self::is_always_false),
            Self::Not(inner) => inner.is_always_true(),
            _ => false,
        }
    }

    /// Whether this constraint is statically satisfied by every document
    /// (empty `And`, `Or` containing one, or `Not` of a contradiction).
    pub fn is_always_true(&self) -> bool {
        match self {
            Self::And(parts) => parts.iter().all(Self::is_always_true),
            Self::Or(parts) => parts.iter().any(Self::is_always_true),
            Self::Not(inner) => inner.is_always_false(),
            _ => false,
        }
    }

    /// The GROQ value of the expression: `true`, `false` or null.
    fn truth(&self, doc: &Value) -> Value {
        match self {
            Self::TypeIn(names) => member(attribute(doc, TYPE_ATTRIBUTE), names),
            Self::IdIn(ids) => member(attribute(doc, ID_ATTRIBUTE), ids),
            Self::IdMatches(pattern) => binary(
                BinaryOp::In,
                attribute(doc, ID_ATTRIBUTE),
                &Value::Path(Arc::clone(pattern)),
            ),
            Self::Compare { path, op, value } => binary(
                op.operator(),
                path.get(doc).unwrap_or(&Value::Null),
                &value.to_value(),
            ),
            Self::Defined(path) => Value::Bool(path.get(doc).is_some_and(|v| !v.is_null())),
            Self::References(ids) => Value::Bool(references_any(doc, ids)),
            Self::Not(inner) => unary(UnaryOp::Not, &inner.truth(doc)),
            Self::And(parts) => fold(LogicOp::And, parts, doc),
            Self::Or(parts) => fold(LogicOp::Or, parts, doc),
        }
    }
}

impl CompareOp {
    fn operator(self) -> BinaryOp {
        match self {
            Self::Eq => BinaryOp::Equal,
            Self::NotEq => BinaryOp::NotEqual,
            Self::Lt => BinaryOp::Less,
            Self::LtEq => BinaryOp::LessOrEqual,
            Self::Gt => BinaryOp::Greater,
            Self::GtEq => BinaryOp::GreaterOrEqual,
        }
    }
}

impl Scalar {
    /// The value; cheap (strings are shared).
    pub fn to_value(&self) -> Value {
        match self {
            Self::Null => Value::Null,
            Self::Bool(b) => Value::Bool(*b),
            Self::Number(n) => Value::number(*n),
            Self::String(s) => Value::String(Arc::clone(s)),
        }
    }
}

fn attribute<'v>(doc: &'v Value, name: &str) -> &'v Value {
    doc.as_object()
        .and_then(|attributes| attributes.get(name))
        .unwrap_or(&Value::Null)
}

/// `value in [names…]`: array membership by GROQ equality.
fn member(value: &Value, names: &[Arc<str>]) -> Value {
    Value::Bool(
        names
            .iter()
            .any(|name| equal(value, &Value::String(Arc::clone(name)))),
    )
}

/// `a && b && …` (or `||`) in three-valued logic; empty `And` is true,
/// empty `Or` false.
fn fold(op: LogicOp, parts: &[Constraint], doc: &Value) -> Value {
    let start = Value::Bool(op == LogicOp::And);
    parts
        .iter()
        .fold(start, |acc, part| logical(op, &acc, &part.truth(doc)))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use serde_json::json;

    use super::{CompareOp, Constraint, Scalar};
    use crate::source::AttrPath;
    use crate::value::{Key, PathPattern, Value};

    fn path(name: &str) -> AttrPath {
        AttrPath::new(vec![Key::from(name)])
    }

    fn compare(name: &str, op: CompareOp, value: Scalar) -> Constraint {
        Constraint::Compare {
            path: path(name),
            op,
            value,
        }
    }

    #[test]
    fn leaves_follow_groq_semantics() {
        let doc = Value::from(json!({"_id": "drafts.a", "_type": "post", "n": 2}));
        assert!(Constraint::TypeIn(vec!["post".into()]).matches(&doc));
        assert!(!Constraint::IdIn(vec!["a".into()]).matches(&doc));
        assert!(Constraint::IdMatches(Arc::new(PathPattern::new("drafts.**"))).matches(&doc));
        assert!(compare("n", CompareOp::GtEq, Scalar::Number(2.0)).matches(&doc));
        assert!(compare("missing", CompareOp::Eq, Scalar::Null).matches(&doc));
        assert!(!compare("n", CompareOp::Lt, Scalar::String("x".into())).matches(&doc));
        assert!(Constraint::Defined(path("n")).matches(&doc));
        assert!(!Constraint::Defined(path("missing")).matches(&doc));
    }

    #[test]
    fn references_are_found_at_any_depth() {
        let doc = Value::from(json!({"a": [{"b": {"_ref": "x", "_weak": true}}], "_ref": 1}));
        let references = |ids: &[&str]| {
            Constraint::References(ids.iter().map(|id| Arc::from(*id)).collect()).matches(&doc)
        };
        // A truthy `_ref` that is no string decides for its object alone.
        assert!(!references(&["x"]));
        let doc = Value::from(json!({"a": [{"b": {"_ref": "x", "_weak": true}}]}));
        let references = |ids: &[&str]| {
            Constraint::References(ids.iter().map(|id| Arc::from(*id)).collect()).matches(&doc)
        };
        assert!(references(&["y", "x"]));
        assert!(!references(&["y"]));
        assert!(!references(&[]));
    }

    #[test]
    fn not_is_three_valued() {
        let doc = Value::from(json!({"n": 2}));
        // `n < "x"` is null, so `!(n < "x")` is null too: rejected.
        let null = compare("n", CompareOp::Lt, Scalar::String("x".into()));
        assert!(!Constraint::Not(Box::new(null.clone())).matches(&doc));
        let or = Constraint::Or(vec![null, compare("n", CompareOp::Eq, Scalar::Number(2.0))]);
        assert!(or.matches(&doc));
        assert!(Constraint::And(Vec::new()).matches(&doc));
        assert!(!Constraint::Or(Vec::new()).matches(&doc));
        assert_eq!(Scalar::Bool(true).to_value(), Value::Bool(true));
    }
}
