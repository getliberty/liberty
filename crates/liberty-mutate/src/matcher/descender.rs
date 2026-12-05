//! One partial evaluation of a path: the head is the next step to match,
//! the tail is what follows once the head has matched.

use std::fmt;

use liberty_value::Value;

use crate::context::Context;
use crate::error::Fault;
use crate::matcher::constraint::test_constraint;
use crate::matcher::probe::{Container, container};
use crate::path::split::descend;
use crate::path::{ConstraintTarget, Expr, to_path};

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Descender {
    pub(crate) head: Option<Expr>,
    pub(crate) tail: Option<Expr>,
}

/// The steps of an expression (`Expression.pathNodes`).
fn path_nodes(expr: Expr) -> Vec<Expr> {
    match expr {
        Expr::Path(nodes) => nodes,
        other => vec![other],
    }
}

impl Descender {
    pub(crate) fn new(head: Option<Expr>, tail: Option<Expr>) -> Self {
        Self { head, tail }
    }

    pub(crate) fn head_is_constraint(&self) -> bool {
        matches!(self.head, Some(Expr::Constraint(_)))
    }

    /// Resolves constraints in the head against `probe` until no head is a
    /// constraint, appending the results to `out`.
    pub(crate) fn iterate_into(
        &self,
        probe: &Value,
        ctx: &mut Context,
        out: &mut Vec<Self>,
    ) -> Result<(), Fault> {
        if !self.head_is_constraint() {
            out.push(self.clone());
            return Ok(());
        }
        let mut result = self.iterate_constraints(probe, ctx)?;
        while result.iter().any(Self::head_is_constraint) {
            let mut next = Vec::new();
            for descender in &result {
                next.extend(descender.iterate_constraints(probe, ctx)?);
            }
            result = next;
        }
        out.append(&mut result);
        Ok(())
    }

    #[cfg(test)]
    fn iterate(&self, probe: &Value) -> Result<Vec<Self>, Fault> {
        let mut out = Vec::new();
        let mut ctx = Context::new(crate::Semantics::MutatorJs);
        self.iterate_into(probe, &mut ctx, &mut out)?;
        Ok(out)
    }

    pub(crate) fn is_recursive(&self) -> bool {
        matches!(self.head, Some(Expr::Recursive(_)))
    }

    pub(crate) fn has_arrived(&self) -> bool {
        self.head.is_none() && self.tail.is_none()
    }

    /// For a recursive head (`..term`), the descenders that start matching
    /// `term` followed by the tail.
    pub(crate) fn extract_recursives(&self) -> Result<Vec<Self>, Fault> {
        let Some(Expr::Recursive(term)) = &self.head else {
            return Ok(Vec::new());
        };
        let term = (**term).clone();
        let joined = match &self.tail {
            Some(tail) => {
                let mut nodes = path_nodes(term);
                nodes.extend(path_nodes(tail.clone()));
                Expr::Path(nodes)
            }
            None => term,
        };
        Self::new(None, Some(joined)).descend()
    }

    fn iterate_constraints(&self, probe: &Value, ctx: &mut Context) -> Result<Vec<Self>, Fault> {
        let Some(Expr::Constraint(constraint)) = &self.head else {
            return Ok(vec![self.clone()]);
        };
        let targets_self = constraint.lhs == ConstraintTarget::SelfRef;
        match (container(probe), probe) {
            (Container::Primitive, _) if targets_self => {
                if test_constraint(constraint, probe)? {
                    self.descend()
                } else {
                    Ok(Vec::new())
                }
            }
            (Container::Array, Value::Array(items)) => {
                ctx.charge(items.len())?;
                let mut matches = Vec::new();
                for (i, item) in items.iter().enumerate() {
                    if test_constraint(constraint, item)? {
                        let index = crate::jsnum::from_usize(i);
                        matches.push(Self::new(Some(Expr::Index(index)), self.tail.clone()));
                    }
                }
                Ok(matches)
            }
            (Container::Object, _) if !targets_self => {
                if test_constraint(constraint, probe)? {
                    self.descend()
                } else {
                    Ok(Vec::new())
                }
            }
            _ => Ok(Vec::new()),
        }
    }

    /// Moves on to the next step after the head has matched.
    pub(crate) fn descend(&self) -> Result<Vec<Self>, Fault> {
        let Some(tail) = &self.tail else {
            return Ok(vec![Self::new(None, None)]);
        };
        Ok(descend(tail)?
            .into_iter()
            .map(|(head, tail)| Self::new(Some(head), tail))
            .collect())
    }
}

impl fmt::Display for Descender {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let head = self.head.as_ref().map_or_default(to_path);
        let tail = self.tail.as_ref().map_or_default(to_path);
        write!(f, "<{head}|{tail}>")
    }
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::*;
    use crate::path::Path;

    fn cases(kind: &str) -> Vec<Value> {
        let text = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/matcher_cases.json"
        ));
        let all: Value = serde_json::from_str(text).expect("the fixture is JSON");
        all[kind]
            .as_array()
            .cloned()
            .expect("the fixture holds an array")
    }

    fn expr(path: &Value) -> Expr {
        let text = path.as_str().expect("the fixture holds a string");
        Path::parse(text)
            .unwrap_or_else(|e| panic!("{e}"))
            .expr()
            .clone()
    }

    /// The single node of a bracketed expression (`inner` in the original).
    fn inner(path: &Value) -> Expr {
        match expr(path) {
            Expr::Union(mut nodes) if nodes.len() == 1 => nodes.remove(0),
            other => other,
        }
    }

    fn strings(descenders: &[Descender]) -> Vec<Value> {
        descenders
            .iter()
            .map(|d| Value::from(d.to_string()))
            .collect()
    }

    #[test]
    fn iterate_resolves_constraints() {
        let cases = cases("iterate");
        assert_eq!(cases.len(), 4);
        for case in cases {
            let d = Descender::new(Some(inner(&case["head"])), Some(expr(&case["tail"])));
            if let Some(text) = case["string"].as_str() {
                assert_eq!(d.to_string(), text);
            }
            let iterated = d
                .iterate(&liberty_value::Value::try_from(&case["probe"]).unwrap())
                .unwrap_or_else(|e| panic!("{e:?}"));
            assert_eq!(Value::Array(strings(&iterated)), case["expected"], "{case}");
        }
    }

    #[test]
    fn recognizes_recursion() {
        for case in cases("isRecursive") {
            let d = Descender::new(Some(expr(&case["head"])), Some(expr(&case["tail"])));
            assert_eq!(Value::Bool(d.is_recursive()), case["expected"], "{case}");
        }
    }

    #[test]
    fn extracts_recursives() {
        for case in cases("extractRecursives") {
            let d = Descender::new(Some(expr(&case["head"])), Some(expr(&case["tail"])));
            let extracted = d.extract_recursives().unwrap_or_else(|e| panic!("{e:?}"));
            assert_eq!(Value::Array(strings(&extracted)), case["expected"]);
        }
    }

    #[test]
    fn descends_step_by_step() {
        for case in cases("descendChain") {
            let head = Some(expr(&case["head"]));
            let mut current = vec![Descender::new(head, Some(expr(&case["tail"])))];
            for expected in case["expected"]
                .as_array()
                .cloned()
                .expect("the fixture holds an array")
            {
                current = current[0].descend().unwrap_or_else(|e| panic!("{e:?}"));
                assert_eq!(Value::Array(strings(&current)), expected);
            }
        }
    }

    #[test]
    fn concatenates_paths() {
        for case in cases("concat") {
            let mut nodes = path_nodes(expr(&case[0]));
            nodes.extend(path_nodes(expr(&case[1])));
            assert_eq!(Value::from(to_path(&Expr::Path(nodes))), case[2]);
        }
    }

    #[test]
    fn a_union_is_one_path_node() {
        assert_eq!(path_nodes(expr(&Value::from("[1,2,3]"))).len(), 1);
    }
}
