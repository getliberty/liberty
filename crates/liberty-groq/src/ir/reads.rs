//! How a lowered query reads documents ([`DocumentReads`]): computed once
//! when the query is compiled ([`crate::Query::document_reads`]), so a
//! server skips opening a document source (a pooled connection) for a
//! query that never reads one, like `1` or `now()`, and a listener refuses
//! a filter that reads documents other than the one changed.
//!
//! Every node kind is listed (no wildcard), so a new kind is classified
//! when it is added. The readers are the nodes whose evaluation reaches
//! `DocumentSource`: `*` (streamed or pushed down), `->`, a hash join over
//! `*` (`Indexed`) and `releases::all()`. `tests/it/suite_reads.rs` checks
//! over every suite query that one classified as not reading evaluates the
//! same over a source that fails every read. `O(nodes)`.

use std::convert::Infallible;

use super::{Func, Ir, Node, NodeKind, node_kinds};
use crate::functions::{DateTimeFunc, GlobalFunc};
use crate::semantics::MatchRules;
use crate::syntax::Span;

/// Which `match` rule dialects use a parameter directly as their pattern
/// (`text match $p`), so `BoundParams` compiles its `MatchPattern` once.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct MatchUse {
    pub(crate) modern: bool,
    pub(crate) legacy: bool,
    pub(crate) text_query: bool,
}

impl MatchUse {
    pub(crate) fn record(&mut self, rules: MatchRules) {
        match rules {
            MatchRules::Modern => self.modern = true,
            MatchRules::Legacy => self.legacy = true,
            MatchRules::TextQuery => self.text_query = true,
        }
    }

    pub(crate) fn any(self) -> bool {
        self.modern || self.legacy || self.text_query
    }
}

/// One parameter slot referenced by `NodeKind::Param(slot)`.
#[derive(Clone, Debug)]
pub(crate) struct ParamSlot {
    pub(crate) name: Box<str>,
    /// First-use span in post-fold tree-walk order, for `UndefinedParameter`.
    pub(crate) span: Span,
    /// Whether this slot appears in the post-fold IR (`false` if folded away).
    pub(crate) live: bool,
    /// Which `match` dialects use this slot directly as their pattern.
    pub(crate) match_use: MatchUse,
}

impl ParamSlot {
    pub(crate) fn new(name: Box<str>, span: Span) -> Self {
        Self {
            name,
            span,
            live: false,
            match_use: MatchUse::default(),
        }
    }
}

/// Static facts computed in one `O(nodes)` pass over the lowered IR.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct QueryFacts {
    pub(crate) reads: DocumentReads,
    pub(crate) uses_clock: bool,
    /// Whether it calls `identity()` (legacy `$identity` included).
    pub(crate) uses_identity: bool,
    /// Nodes of the lowered tree: what a compiled query's size is
    /// estimated from (`Query::weight`).
    pub(crate) nodes: u64,
}

/// Where a query reads the document source, counted over its nodes (a
/// node evaluated many times counts once).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DocumentReads {
    /// Reads of the document set: `*` (streamed, pushed down or hash
    /// joined) and `releases::all()`.
    pub scans: u32,
    /// Dereferences (`->`).
    pub derefs: u32,
}

impl DocumentReads {
    /// Whether evaluating the query may read the document source.
    pub fn any(self) -> bool {
        self.scans > 0 || self.derefs > 0
    }
}

/// How evaluating `ir` may read the document source, the clock or the
/// caller: its body and the defaults of its parameters. `O(nodes)`.
pub(crate) fn query_facts(ir: &mut Ir) -> QueryFacts {
    let mut facts = QueryFacts::default();
    count(&mut ir.root, &mut facts);
    for (_, default) in &mut ir.param_defaults {
        count(default, &mut facts);
    }
    facts
}

fn count(node: &mut Node, facts: &mut QueryFacts) {
    let (scans, derefs, clock) = match &node.kind {
        NodeKind::Everything | NodeKind::Indexed { .. } => (1, 0, false),
        NodeKind::Deref { .. } => (0, 1, false),
        NodeKind::Call { func, .. } => (
            u32::from(matches!(func, Func::Releases(_))),
            0,
            matches!(
                func,
                Func::Global(GlobalFunc::Now) | Func::DateTime(DateTimeFunc::Now)
            ),
        ),
        node_kinds!(
            NodeKind::Const(_),
            NodeKind::Param(_),
            NodeKind::This,
            NodeKind::Parent(_),
            NodeKind::Context(_),
            operators,
            NodeKind::Pipe { .. },
            steps,
            NodeKind::ParamBracket { .. },
            NodeKind::Selector(_),
            NodeKind::Tuple(_),
            NodeKind::Shared { .. },
            NodeKind::Invariant { .. },
        ) => (0, 0, false),
    };
    facts.reads.scans += scans;
    facts.reads.derefs += derefs;
    facts.uses_clock |= clock;
    facts.uses_identity |= matches!(
        &node.kind,
        NodeKind::Call {
            func: Func::Global(GlobalFunc::Identity),
            ..
        }
    );
    facts.nodes += 1;
    let Ok(()) = node.try_for_each_child_mut::<Infallible>(&mut |child| {
        count(child, facts);
        Ok(())
    });
}

#[cfg(test)]
mod tests {
    use crate::parse;

    use super::DocumentReads;

    fn document_reads(query: &str) -> DocumentReads {
        parse(query)
            .unwrap_or_else(|e| panic!("{query}: {e}"))
            .document_reads()
    }

    fn reads(query: &str) -> bool {
        document_reads(query).any()
    }

    #[test]
    fn constants_and_parameters_read_nothing() {
        for query in ["1", "now()", "$p", "{\"a\": [1, 2][0]}", "count([1, 2])"] {
            assert!(!reads(query), "{query}");
        }
    }

    #[test]
    fn everything_derefs_and_releases_read() {
        for query in [
            "*",
            "count(*[_type == 'a'])",
            "{\"a\": *[0]}",
            "$p->",
            "[1][0]{\"r\": ^->}",
            "releases::all()",
            "*[_type == 'a']{\"b\": *[_id == ^.ref]}",
        ] {
            assert!(reads(query), "{query}");
        }
    }

    #[test]
    fn scans_and_derefs_are_counted() {
        for (query, scans, derefs) in [
            ("*[_type == 'a']", 1, 0),
            ("*[_type == 'a' && ref->name == 'x']", 1, 1),
            ("*[_id in *[_type == 'b']._id]", 2, 0),
            ("*[_type == 'a']{'b': *[_id == ^.ref][0], 'c': c->}", 2, 1),
            ("releases::all()", 1, 0),
        ] {
            assert_eq!(
                document_reads(query),
                DocumentReads { scans, derefs },
                "{query}"
            );
        }
    }

    #[test]
    fn clock_calls_are_detected() {
        for query in [
            "now()",
            "dateTime::now()",
            "false && _updatedAt < now()",
            "fn a::t($x) = $x{'t': now()}; a::t({'a': 1})",
        ] {
            assert!(parse(query).unwrap().uses_clock(), "{query}");
        }
        for query in [
            "1",
            "_type == 'post'",
            "dateTime('2025-01-01T00:00:00Z')",
            "identity()",
        ] {
            assert!(!parse(query).unwrap().uses_clock(), "{query}");
        }
    }

    #[test]
    fn identity_reads_are_detected() {
        use crate::{GroqVersion, ParseOptions, parse_with};
        let legacy = ParseOptions {
            version: GroqVersion::Legacy,
            ..ParseOptions::default()
        };
        assert!(
            parse_with("*[author == $identity]", &legacy)
                .unwrap()
                .uses_identity()
        );
        assert!(parse("*[author == identity()]").unwrap().uses_identity());
        for query in ["*[author == $identity]", "now()", "sanity::dataset()"] {
            assert!(!parse(query).unwrap().uses_identity(), "{query}");
        }
    }
}
