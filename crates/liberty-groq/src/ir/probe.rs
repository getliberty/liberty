//! The decorrelation plan of a `*[…]` filter evaluated once per element
//! of an enclosing traversal (`NodeKind::Indexed`, `eval::join`): its
//! predicate as the conjuncts `&&` evaluates in order, the leading ones
//! that restrict the documents the same way in every evaluation (the
//! domain), and the one after them that joins each document to the
//! enclosing element through a hash index (the term).

use super::Node;

/// How a term relates a document's value to its key (modern `==` and
/// `in`, `semantics::equal` and `semantics::contains`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum KeyTest {
    /// `value == key` (either side): never null.
    Equal,
    /// `value in key`: never null when `key` is an array (any other key
    /// makes every document a candidate).
    In,
    /// `key in value`: null for a document whose value is not an array,
    /// so such documents stay candidates.
    Contains,
}

/// Which operand of a term's `Binary` is the document's value; the other
/// is the key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Side {
    Left,
    Right,
}

/// A conjunct the index answers: a test between a value of the document
/// (it reads only `@`) and keys that are the same for every document of
/// one filter evaluation (each reads `^`, never `@`). The join evaluates
/// the keys once per filter evaluation (`eval::join::keys::Keys`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Term {
    /// `Binary(op, left, right)`: `value op key` or `key op value`.
    Key { test: KeyTest, value: Side },
    /// `references(keys…)`: never null.
    References,
}

/// The plan of one indexed filter. `conjuncts` is the predicate itself:
/// `a && (b && c)` is `[a, b, c]`, kept when every one is exactly `true`
/// and evaluated up to the first `false`, as `&&` evaluates it.
#[derive(Clone, Debug)]
pub(crate) struct Probe {
    pub(crate) conjuncts: Box<[Node]>,
    /// How many leading conjuncts read `@` and no enclosing scope: the
    /// documents for which none is `false` are the filter's domain, the
    /// same in every evaluation.
    pub(crate) domain: usize,
    /// The conjunct right after the domain's, when it joins the document
    /// to the enclosing element.
    pub(crate) term: Option<Term>,
}

impl Probe {
    /// The term's conjunct, if the plan has a term.
    pub(crate) fn term_node(&self) -> Option<(Term, &Node)> {
        Some((self.term?, self.conjuncts.get(self.domain)?))
    }
}
