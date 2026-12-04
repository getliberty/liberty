//! Decorrelation: the plan (`ir::Probe`) of a `*[…]` filter evaluated once
//! per element of an enclosing traversal, from its predicate alone.
//!
//! The predicate's conjuncts are taken in evaluation order (`&&` nested
//! any way: `a && (b && c)` is `a, b, c`) and classified:
//!
//! - a **domain** conjunct reads `@` and no enclosing scope
//!   (`_type == "movie"`, `vote_average > 6`, `references("a")`) and
//!   cannot fail: it is the same in every evaluation;
//! - a **term** joins the document to the enclosing element: modern
//!   `value == key` (either side), `value in key`, `key in value` or
//!   `references(keys…)`, where `value` reads only `@` and each key reads
//!   `^` but never `@`, and neither can fail.
//!
//! **The plan is the leading run of domain conjuncts, then a term if the
//! next conjunct is one.** These are exactly the conjuncts the scan
//! evaluates on every document of the domain: `&&` evaluates a conjunct
//! only where every one before it is not `false`, so a conjunct behind
//! any other is not planned (it may never run in the scan). A
//! `references()` term with no domain is not planned: its index pays for
//! itself only from the steps a domain saves (`eval::join`, "Cost").
//!
//! **Why skipping is exact.** A document is skipped only when a domain
//! conjunct is `false` for it, or the term is: `false && x` is `false`
//! for every `x`, and every conjunct the scan evaluates before the
//! deciding one cannot fail, so skipping it skips no error. Legacy
//! operators (`==` with other null rules, `&&` evaluating both sides) are
//! never split or joined.
//!
//! **Keys are evaluated once per filter evaluation**, by the join itself
//! (`eval::join::keys::Keys`), never from a cell: an `Invariant` cell
//! sharing wrapped around a key is unwrapped, so the plan and its cost are
//! the same with sharing on and off.

use super::reads::{Reads, analyze};
use super::walk::Context;
use crate::functions::GlobalFunc;
use crate::ir::{Func, KeyTest, Node, NodeKind, Probe, Side, Term, node_kinds};
use crate::semantics::{BinaryOp, Operator};

/// How many leading conjuncts of `predicate` form the domain, and the term
/// after them; `None` when there is neither.
pub(super) fn plan(predicate: &Node) -> Option<(usize, Option<Term>)> {
    let conjuncts = predicate.conjuncts();
    // A conjunct that reads neither the document nor an enclosing scope
    // may fold to a constant once parameters are bound (`lower::bind`),
    // folding `&&` nodes away with it: the scan would then charge less than
    // the conjuncts the plan evaluates (`eval::join`, "Cost").
    if conjuncts.iter().any(|conjunct| constant(conjunct)) {
        return None;
    }
    let domain = conjuncts
        .iter()
        .take_while(|conjunct| matches!(classify(conjunct), Some(Class::Domain)))
        .count();
    let term = match conjuncts
        .get(domain)
        .and_then(|conjunct| classify(conjunct))
    {
        Some(Class::Term(term)) if domain > 0 || term != Term::References => Some(term),
        Some(Class::Term(_) | Class::Domain | Class::Other) | None => None,
    };
    (domain > 0 || term.is_some()).then_some((domain, term))
}

/// The plan of `predicate` (planned by [`plan`]), owning its conjuncts.
/// The term's keys stay in the `Invariant` cells sharing may have wrapped
/// them in: a key set the index allowance cannot hold is read through its
/// cell, as the shared scan reads it (`eval::join::keys`).
pub(super) fn probe(predicate: Node, (domain, term): (usize, Option<Term>)) -> Probe {
    Probe {
        conjuncts: predicate.into_conjuncts().into(),
        domain,
        term,
    }
}

/// What a conjunct is to the plan.
enum Class {
    Term(Term),
    Domain,
    /// Cannot fail, but neither restricts nor joins.
    Other,
}

/// `conjunct`'s class; `None` when it may fail.
fn classify(conjunct: &Node) -> Option<Class> {
    let reads = reads_of(conjunct, true)?;
    if let Some(term) = term(conjunct) {
        // A term whose keys read no enclosing scope restricts the domain.
        return Some(if reads.outer() {
            Class::Term(term)
        } else {
            Class::Domain
        });
    }
    if reads.fallible {
        return None;
    }
    Some(if reads.outer() || reads.reads.element {
        Class::Other
    } else {
        Class::Domain
    })
}

/// `node` as a term, if it is one.
fn term(node: &Node) -> Option<Term> {
    match &node.kind {
        NodeKind::Binary(Operator::Modern(op), left, right) => {
            let (test, value) = match op {
                BinaryOp::Equal if is_value(left) && is_key(right) => (KeyTest::Equal, Side::Left),
                BinaryOp::Equal if is_key(left) && is_value(right) => (KeyTest::Equal, Side::Right),
                BinaryOp::In if is_value(left) && is_key(right) => (KeyTest::In, Side::Left),
                BinaryOp::In if is_key(left) && is_value(right) => (KeyTest::Contains, Side::Right),
                _ => return None,
            };
            Some(Term::Key { test, value })
        }
        NodeKind::Call {
            func: Func::Global(GlobalFunc::References),
            args,
            ..
        } => args.iter().all(is_key).then_some(Term::References),
        _ => None,
    }
}

/// Whether `node` is a document's value: it reads `@` and nothing else,
/// and cannot fail.
fn is_value(node: &Node) -> bool {
    reads_of(node, false).is_some_and(|r| r.own() && !r.outer() && !r.reads.element && !r.fallible)
}

/// Whether `node` reads neither `@` nor an enclosing scope: the same for
/// every document of every evaluation.
fn constant(node: &Node) -> bool {
    reads_of(node, false).is_some_and(|r| !r.own() && !r.outer() && !r.reads.element)
}

/// Whether `node` is a key: it reads no `@`, so it is the same for every
/// document of one filter evaluation, and cannot fail.
fn is_key(node: &Node) -> bool {
    reads_of(node, false).is_some_and(|r| !r.own() && !r.reads.element && !r.fallible)
}

/// What a predicate operand reads, from its scope, and whether it may
/// fail.
struct Seen {
    reads: Reads,
    fallible: bool,
}

impl Seen {
    fn own(&self) -> bool {
        self.reads.levels.reads_own()
    }

    fn outer(&self) -> bool {
        self.reads.levels.reads_outer()
    }
}

/// What `node` reads in the predicate's scope; `None` only when `node`
/// may fail and `strict` (a conjunct may be a fallible-looking term:
/// `references()` is a call).
fn reads_of(node: &Node, strict: bool) -> Option<Seen> {
    let mut node = node.clone();
    let fallible = !infallible(&mut node);
    if fallible && strict && term(&node).is_none() {
        return None;
    }
    let cx = Context {
        per_element: true,
        predicate: true,
        ..Context::default()
    };
    Some(Seen {
        reads: analyze(&mut node, cx),
        fallible,
    })
}

/// Whether evaluating `node` can only fail by a limit: no scan or
/// dereference (the source may fail), no call, no pipe, no tuple, no
/// unbound bracket.
fn infallible(node: &mut Node) -> bool {
    let own = match &node.kind {
        node_kinds!(
            NodeKind::Const(_),
            NodeKind::Param(_),
            NodeKind::This,
            NodeKind::Parent(_),
            NodeKind::Context(_),
            operators,
            steps,
            NodeKind::Invariant { .. },
        ) => true,
        NodeKind::Everything
        | NodeKind::Call { .. }
        | NodeKind::Pipe { .. }
        | NodeKind::Deref { .. }
        | NodeKind::ParamBracket { .. }
        | NodeKind::Selector(_)
        | NodeKind::Tuple(_)
        | NodeKind::Shared { .. }
        | NodeKind::Indexed { .. } => false,
    };
    own && node
        .try_for_each_child_mut(&mut |child| if infallible(child) { Ok(()) } else { Err(()) })
        .is_ok()
}
