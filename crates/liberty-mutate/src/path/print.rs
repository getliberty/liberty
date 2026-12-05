//! Prints a path back to text (`toPath` in `@sanity/mutator`).

use std::fmt;

use liberty_value::{NumberText, Str, Value};

use crate::path::ast::{Constraint, ConstraintTarget, Expr, Literal, Path, Test};

impl fmt::Display for Path {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&to_path(&self.expr))
    }
}

impl fmt::Display for Expr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&to_path(self))
    }
}

/// Prints an expression the way `@sanity/mutator`'s `toPath` does.
pub(crate) fn to_path(expr: &Expr) -> String {
    print(expr, false)
}

fn truthy(n: Option<f64>) -> Option<f64> {
    n.filter(|v| *v != 0.0 && !v.is_nan())
}

fn print(expr: &Expr, in_union: bool) -> String {
    match expr {
        Expr::Attribute(name) => name.to_string(),
        Expr::SelfRef => "@".to_owned(),
        Expr::Index(value) if in_union => NumberText::new().string(*value).to_owned(),
        Expr::Index(value) => format!("[{}]", NumberText::new().string(*value)),
        Expr::Range(range) => {
            let mut out = String::new();
            if !in_union {
                out.push('[');
            }
            if let Some(start) = truthy(range.start) {
                out.push_str(NumberText::new().string(start));
            }
            out.push(':');
            if let Some(end) = truthy(range.end) {
                out.push_str(NumberText::new().string(end));
            }
            if let Some(step) = truthy(range.step) {
                out.push(':');
                out.push_str(NumberText::new().string(step));
            }
            if !in_union {
                out.push(']');
            }
            out
        }
        Expr::Constraint(constraint) if in_union => constraint_inner(constraint),
        Expr::Constraint(constraint) => format!("[{}]", constraint_inner(constraint)),
        Expr::Path(nodes) => {
            let mut out = String::new();
            for (i, node) in nodes.iter().enumerate() {
                out.push_str(&to_path(node));
                if let Some(next) = nodes.get(i + 1) {
                    let next_text = to_path(next);
                    if !next_text.starts_with('[') && !next_text.starts_with("..") {
                        out.push('.');
                    }
                }
            }
            out
        }
        Expr::Union(nodes) => {
            let inner: Vec<String> = nodes.iter().map(|n| print(n, true)).collect();
            format!("[{}]", inner.join(","))
        }
        Expr::Recursive(term) => format!("..{}", print(term, false)),
    }
}

fn constraint_inner(constraint: &Constraint) -> String {
    let lhs = match &constraint.lhs {
        ConstraintTarget::SelfRef => "@".to_owned(),
        ConstraintTarget::Attribute(name) => name.to_string(),
        ConstraintTarget::Path(names) => names.join("."),
    };
    match &constraint.test {
        Test::Exists => format!("{lhs} ?"),
        Test::Compare(op, literal) => {
            let rhs = match literal {
                // Quoted and escaped as `JSON.stringify` does.
                Literal::String(value) => Value::String(Str::from(value.as_str())).to_json_string(),
                Literal::Number(value) => NumberText::new().string(*value).to_owned(),
                Literal::Boolean(value) => value.to_string(),
            };
            format!("{lhs} {} {rhs}", op.symbol())
        }
    }
}
