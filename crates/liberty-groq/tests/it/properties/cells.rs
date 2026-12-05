//! Join plans over predicates whose `Invariant` cells the planner reads
//! again (`lower::hoist::walk`): a cell that is a whole filter predicate
//! on a `Map` body's chain or as its body, and cells nested in cells.
//! Each query evaluates as the naive run does, and passes each limit set
//! to exactly what the run without sharing, without the index, or without
//! both needs (`tight::passes_where_naive_passes`).

use liberty_groq::{Indexing, Sharing};

use super::joins::join_source;
use super::sharing::outcome;
use super::tight::{PAIRS, Pair, passes_where_naive_passes};

/// The pairs of `tight::PAIRS`, and sharing against no sharing with the
/// index on both: a plan sharing changes shows there.
const CELL_PAIRS: [Pair; 4] = [
    PAIRS[0],
    PAIRS[1],
    PAIRS[2],
    ((Sharing::On, Indexing::On), (Sharing::Off, Indexing::On)),
];

/// A join per outer `b` document whose second conjunct is `conjunct`
/// evaluates as the naive run does, with `$p` 0 and 1, and passes each
/// limit at exactly the need of each run of [`CELL_PAIRS`].
fn evaluates_as_the_naive_run(conjunct: &str) {
    let source = join_source(0);
    let query = format!(
        "*[_type == 'b'] | order(_id) {{'x': *[_type == 'a' && {conjunct} && references(^._id)]._id}}"
    );
    for p in 0..2 {
        let naive = outcome(&query, (Sharing::Off, Indexing::Off), p, &source);
        // The runs with the index, each once: (On, On) and (Off, On).
        for fast in [(Sharing::On, Indexing::On), (Sharing::Off, Indexing::On)] {
            assert_eq!(
                outcome(&query, fast, p, &source),
                naive,
                "{query} with $p = {p} under {fast:?}"
            );
        }
        for pair in CELL_PAIRS {
            if let Err(error) = passes_where_naive_passes(&query, 0, p, pair) {
                panic!("{error}");
            }
        }
    }
}

#[test]
fn a_cell_on_a_body_chain() {
    // `[]`'s body chain ends in a filter whose predicate reads only the
    // `a` document: a cell one scope below the conjunct.
    evaluates_as_the_naive_run("[1, 2][][^._id == 'a3'] == []");
}

#[test]
fn a_cell_as_a_body() {
    evaluates_as_the_naive_run("[{'v': [1]}][].v[^._id == 'a3'] == []");
}

/// Under the old walk these cases still pass: the misplan costs no steps
/// on these documents, so here they check results and limits only. The
/// plan itself is guarded by `lower::hoist::tests::
/// a_cell_on_a_body_chain_or_in_a_cell_reads_where_its_node_reads`.
#[test]
fn a_cell_in_a_cell() {
    // The innermost predicate reads the `a` document two scopes up: a cell
    // inside the middle predicate, itself a cell reading `^`.
    evaluates_as_the_naive_run("*[^._id == *[^.^._id == 'a3'][0]._id][0] == null");
    evaluates_as_the_naive_run("*[^._id == 'a3' && *[^.^._id == 'a4'][0] == null][0] == null");
}
