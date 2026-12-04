//! What the hoisting pass (`share`) rewrites: which nodes it shares,
//! caches per filter evaluation, and plans as joins.

use crate::ir::{Node, NodeKind};
use crate::lower::expr::lowerer::lower_default as lower;
use crate::{Indexing, ParseOptions, Sharing, syntax};

/// How many nodes of `query` (lowered with `sharing` and `indexing`)
/// `test` holds for.
fn count_in(query: &str, options: &ParseOptions, test: fn(&NodeKind) -> bool) -> usize {
    fn count(node: &mut Node, test: fn(&NodeKind) -> bool) -> usize {
        let own = usize::from(test(&node.kind));
        let mut inner = 0;
        let Ok(()) = node.try_for_each_child_mut::<std::convert::Infallible>(&mut |child| {
            inner += count(child, test);
            Ok(())
        });
        own + inner
    }
    let program = syntax::testing::parse(query).unwrap_or_else(|e| panic!("{query}: {e}"));
    let mut ir = lower(&program, options).unwrap_or_else(|e| panic!("{query}: {e}"));
    count(&mut ir.root, test)
}

fn shared(query: &str) -> usize {
    count_in(query, &ParseOptions::default(), |kind| {
        matches!(kind, NodeKind::Shared { .. })
    })
}

fn invariants(query: &str) -> usize {
    count_in(query, &ParseOptions::default(), |kind| {
        matches!(kind, NodeKind::Invariant { .. })
    })
}

/// The cells sharing makes without a join plan.
fn shared_invariants(query: &str) -> usize {
    let options = ParseOptions {
        indexing: Indexing::Off,
        ..ParseOptions::default()
    };
    count_in(query, &options, |kind| {
        matches!(kind, NodeKind::Invariant { .. })
    })
}

/// The plan of the first `Indexed` node of `query`: how many conjuncts
/// its domain has, and whether a term follows them.
fn plan(query: &str) -> Option<(usize, bool)> {
    plan_with(query, &ParseOptions::default())
}

/// [`plan`] with `options`.
fn plan_with(query: &str, options: &ParseOptions) -> Option<(usize, bool)> {
    fn find(node: &mut Node) -> Option<(usize, bool)> {
        if let NodeKind::Indexed { probe, .. } = &node.kind {
            return Some((probe.domain, probe.term.is_some()));
        }
        let mut found = None;
        let Ok(()) = node.try_for_each_child_mut::<std::convert::Infallible>(&mut |child| {
            found = found.or_else(|| find(child));
            Ok(())
        });
        found
    }
    let program = syntax::testing::parse(query).unwrap_or_else(|e| panic!("{query}: {e}"));
    let mut ir = lower(&program, options).unwrap_or_else(|e| panic!("{query}: {e}"));
    find(&mut ir.root)
}

fn indexed(query: &str) -> usize {
    count_in(query, &ParseOptions::default(), |kind| {
        matches!(kind, NodeKind::Indexed { .. })
    })
}

#[test]
fn shares_uncorrelated_subqueries_per_element() {
    assert_eq!(shared("*[_id in *[_type == 'a']._id]"), 1);
    assert_eq!(shared("*{'n': count(*[_type == 'a'])}"), 1);
    assert_eq!(
        shared("*[0..2]{'all': *[_type == 'genre'] | order(name)}"),
        1
    );
    assert_eq!(shared("*.x[@ in *[b > 1].c]"), 1);
    assert_eq!(shared("*[] | order(count(*[x == 1]))"), 1);
    // Nested: the outer subquery is shared, and inside it the inner one
    // (per element of the outer subquery's own filter).
    assert_eq!(shared("*[_id in *[_id in *[a]._id]._id]"), 2);
}

#[test]
fn never_shares_correlated_or_top_level_subqueries() {
    assert_eq!(shared("*[_type == 'a']"), 0);
    assert_eq!(shared("count(*[_type == 'a'])"), 0);
    assert_eq!(shared("*{'m': *[_id == ^._id]}"), 0);
    assert_eq!(shared("*{'m': *[references(^._id)]}"), 0);
    // An impure call reads the scope; its uncorrelated argument does not.
    assert_eq!(shared("*[references(*[0]._id)]"), 1);
    assert_eq!(shared("*{'all': *}"), 0);
    assert_eq!(shared("*[] | score(_id in *[a]._id)"), 0);
    // A map body that reads its element.
    assert_eq!(shared("*[].x[*[0]._id == @]"), 1);
    assert_eq!(shared("*[]{'a': x}.a"), 0);
}

#[test]
fn shares_the_uncorrelated_base_of_a_correlated_filter() {
    assert_eq!(shared("*{'m': *[_type == 'x'][_id == ^._id]}"), 1);
}

#[test]
fn caches_what_a_predicate_reads_only_from_outer_scopes() {
    // The join key: per movie, not per person. A join plan keeps its
    // cell: a key set the index allowance cannot hold is read through it
    // (`eval::join::keys`).
    let key = "*{'c': *[_type == 'p' && _id in ^.cast[].person._ref]}";
    assert_eq!(shared_invariants(key), 1);
    assert_eq!(invariants(key), 1);
    assert_eq!(shared_invariants("*{'m': *[title == ^.name + ' C']}"), 1);
    // Not a join term: a cell with indexing too.
    assert_eq!(invariants("*{'m': *[title > ^.name + ' C']}"), 1);
    // Two levels up, inside a nested filter's predicate.
    assert_eq!(
        shared_invariants("*{'m': *[a == 1]{'n': *[b == ^.^.x.y[0]]}}"),
        1
    );
    // Only the outermost: `count(…)` holds the attribute read.
    assert_eq!(invariants("*{'m': *[n > count(^.items[x > 1])]}"), 1);
}

#[test]
fn never_caches_what_reads_the_element_or_costs_nothing() {
    // Reads `@`.
    assert_eq!(invariants("*{'m': *[_id in tags[]]}"), 0);
    assert_eq!(invariants("*{'m': *[references(^._id)]}"), 0);
    assert_eq!(invariants("*{'m': *[x == ^.y + n]}"), 0);
    // As cheap as a cell: sharing leaves it; a join plan evaluates its
    // term's keys itself.
    assert_eq!(shared_invariants("*{'m': *[_id == ^._id]}"), 0);
    assert_eq!(shared_invariants("*{'m': *[_id == ^.a.b]}"), 0);
    assert_eq!(invariants("*{'m': *[_id == ^._id]}"), 0);
    // Not a predicate: a projection's attributes.
    assert_eq!(invariants("*{'m': ^.x + 1}"), 0);
    // Not per element.
    assert_eq!(invariants("*[_id in $ids[]]"), 0);
    // Off with sharing and indexing.
    let off = ParseOptions {
        sharing: Sharing::Off,
        indexing: Indexing::Off,
        ..ParseOptions::default()
    };
    let query = "*{'c': *[_type == 'p' && _id in ^.cast[].person._ref]}";
    assert_eq!(
        count_in(query, &off, |kind| matches!(
            kind,
            NodeKind::Invariant { .. }
        )),
        0
    );
}

#[test]
fn indexes_per_element_scans_with_leading_key_terms() {
    assert_eq!(
        indexed("*{'m': *[_type == 'movie' && references(^._id)]}"),
        1
    );
    assert_eq!(
        indexed("*{'c': *[_type == 'p' && _id in ^.cast[]._ref]}"),
        1
    );
    assert_eq!(indexed("*{'c': *[^.ref == _id]}"), 1);
    assert_eq!(indexed("*{'c': count(*[_type == $t && x > ^.n])}"), 1);
    // A term behind conjuncts that cannot fail.
    assert_eq!(indexed("*{'m': *[x > 1 && _id == ^._id]}"), 1);
    assert_eq!(
        indexed("*{'m': *[_type == 'p' && n > 6 && references(^._id)]}"),
        1
    );
    // Not per element, not a scan of `*`, a term only behind a
    // conjunct that may fail (a dereference reads the source).
    assert_eq!(indexed("*[_type == 'movie']"), 0);
    assert_eq!(indexed("*{'m': ^.list[_id == ^._id]}"), 0);
    assert_eq!(indexed("*{'m': *[x->y > 1 && _id == ^._id]}"), 0);
    // A conjunct reading only `@` restricts the domain; a key that
    // reads the element, or may fail, joins nothing.
    assert_eq!(indexed("*{'m': *[_id == _type]}"), 1);
    assert_eq!(indexed("*{'m': *[_id == ^.ref->_id]}"), 0);
    assert_eq!(indexed("*{'m': *[_id == ^.a + _type]}"), 0);
    // An expression of `@` joined to one of `^`.
    assert_eq!(indexed("*{'m': *[^.name == title + ' C']}"), 1);
    assert_eq!(indexed("*{'m': *[^._id in tags[]]}"), 1);
    // `references()` builds its index from the steps a domain saves: alone
    // it is not planned.
    assert_eq!(indexed("*{'m': *[references(^._id)]}"), 0);
    let off = ParseOptions {
        indexing: Indexing::Off,
        ..ParseOptions::default()
    };
    let query = "*{'m': *[_type == 'movie' && references(^._id)]}";
    assert_eq!(
        count_in(query, &off, |kind| matches!(kind, NodeKind::Indexed { .. })),
        0
    );
}

#[test]
fn plans_only_the_conjuncts_every_document_evaluates() {
    // The leading run of domain conjuncts, then the term.
    assert_eq!(
        plan("*{'m': *[_type == 'p' && n > 6 && references(^._id) && x == 1]}"),
        Some((2, true))
    );
    // `&&` evaluates a conjunct after the term only where the term holds,
    // so no domain conjunct follows it into the plan.
    assert_eq!(
        plan("*{'x': *[_id == ^.ref && p[v == 49][0].v == 49]}"),
        Some((0, true))
    );
    // A conjunct that is neither ends the plan: what follows it is
    // evaluated only where it is not `false`.
    assert_eq!(
        plan("*{'x': *[^.ref == 'nope' && p[v == 49][0].v == 49]}"),
        None
    );
    assert_eq!(plan("*{'x': *[^.flag == true && p[0].v == ^.k]}"), None);
    assert_eq!(
        plan("*{'x': *[_type == 'i' && ^.flag && _id == ^.k]}"),
        Some((1, false))
    );
    // A conjunct of neither scope may fold away with its `&&` once
    // parameters are bound: not planned.
    assert_eq!(
        plan("*{'x': *[_type == 'i' && $p == 1 && _id == ^.k]}"),
        None
    );
    assert_eq!(plan("*{'x': *[defined(1) && 'a1' >= $p]}"), None);
}

#[test]
fn a_cell_inside_a_conjunct_reads_where_its_node_reads() {
    // The innermost predicate reads only `^` (the middle filter's
    // document): a cell. Seen from the middle predicate, the conjunct
    // still reads that document, so it is no constant and the plan is the
    // same with sharing on and off.
    let query = "*{'x': *[references('a') && *[^._id == 1][0] == $p]}";
    assert_eq!(invariants(query), 1);
    assert_eq!(plan_with(query, &unshared()), Some((1, false)));
    assert_eq!(plan(query), Some((1, false)));
}

/// The default options with sharing off.
fn unshared() -> ParseOptions {
    ParseOptions {
        sharing: Sharing::Off,
        ..ParseOptions::default()
    }
}

#[test]
fn a_cell_on_a_body_chain_or_in_a_cell_reads_where_its_node_reads() {
    // Each second conjunct reads the outer document only through a cell
    // that is a whole filter predicate (one scope below): on a `Map`
    // body's chain, as a body, or holding another such cell. The plan is
    // the same with sharing on and off.
    for (conjunct, domain) in [
        ("[1, 2][][^._id == 1] == []", 2),
        ("$p[].v[^._id == 1] == []", 2),
        ("*[^._id == *[^.^._id == 1][0]][0] == $p", 1),
        ("*[^._id == 1 && *[^.^._id == 2][0] == null][0] == $p", 1),
    ] {
        let query = format!("*{{'x': *[references('a') && {conjunct}]}}");
        assert_eq!(invariants(&query), 1, "{query}");
        let expected = Some((domain, false));
        assert_eq!(plan_with(&query, &unshared()), expected, "{query}");
        assert_eq!(plan(&query), expected, "{query}");
    }
}
