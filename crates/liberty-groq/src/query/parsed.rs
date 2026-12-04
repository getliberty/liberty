//! [`Query`]: a parsed, validated and lowered query, and the parse entry
//! points.

use liberty_core::Limits;

use super::options::ParseOptions;
use crate::eval::{EvalContext, OutputMark};
use crate::lower::Folding;
use crate::value::Value;
use crate::{Error, ir, lower, syntax};

/// A parsed, validated and lowered GROQ query. Parse once, evaluate many
/// times.
#[derive(Debug)]
pub struct Query {
    pub(super) ir: ir::Ir,
    /// What compiling charged: its folds are evaluation, and the constants
    /// they built are held by `ir` while it is evaluated (SEC-1).
    pub(super) folded: OutputMark,
    /// How evaluating it may read the document source.
    reads: ir::DocumentReads,
    /// Whether evaluating it calls `now()` or `dateTime::now()`.
    uses_clock: bool,
    /// Whether evaluating it calls `identity()`.
    uses_identity: bool,
    /// Nodes of `ir.root`, for [`Query::weight`].
    nodes: u64,
}

impl Query {
    /// Whether evaluating this query may read the document source (`*`,
    /// `->`, `releases::all()`). When `false`, [`evaluate`] never calls the
    /// source, so a caller may skip opening one (a pooled connection) and
    /// pass any source, e.g. an empty [`MemorySource`](crate::MemorySource).
    pub fn reads_documents(&self) -> bool {
        self.reads.any()
    }

    /// Where evaluating this query reads the document source: how many
    /// scans of the document set and dereferences it holds.
    pub fn document_reads(&self) -> ir::DocumentReads {
        self.reads
    }

    /// Whether evaluating this query calls a clock function (`now()` or
    /// `dateTime::now()`).
    pub fn uses_clock(&self) -> bool {
        self.uses_clock
    }

    /// Whether evaluating this query may read the caller's identity
    /// (`identity()`, or legacy GROQ's default `$identity`): whether its
    /// answer can differ between callers that differ only in who they are.
    pub fn uses_identity(&self) -> bool {
        self.uses_identity
    }

    /// An estimate of the heap bytes this query holds besides its text,
    /// for weighing it in a cache (`query::cache`): its nodes, each with
    /// the boxes and slices it owns; what they hold that comes from the
    /// text of `text_len` bytes, at most twice it (a literal is shared,
    /// never copied per use, and what is compiled from one, a `match`
    /// pattern, is no larger than it again); and the constants folding
    /// built. Checked against the allocator (`tests/it/query_cache/`).
    /// `O(1)`.
    pub(crate) fn weight(&self, text_len: usize) -> u64 {
        let own = size_of::<Self>() as u64;
        own.saturating_add(self.nodes.saturating_mul(NODE_BYTES))
            .saturating_add((text_len as u64).saturating_mul(2))
            .saturating_add(self.folded.bytes())
    }

    /// The lowered query, for this crate's tests.
    #[cfg(test)]
    pub(crate) fn ir(&self) -> &ir::Ir {
        &self.ir
    }
}

/// Heap bytes one lowered node owns on average: the node itself plus the
/// boxes, slices and names it holds (`Query::weight`). Calibrated with the
/// allocator over Studio-shaped texts and the GROQ suite
/// (`tests/it/query_cache/weight.rs`), rounded up.
const NODE_BYTES: u64 = 128;

/// Queries, contexts, sources and values cross threads (one parsed query is
/// shared by many requests).
const _: () = {
    const fn send_sync<T: Send + Sync>() {}
    send_sync::<Query>();
    send_sync::<EvalContext>();
    send_sync::<crate::source::MemorySource>();
    send_sync::<Value>();
};

/// Parses `query` in [`Mode::Normal`].
pub fn parse(query: &str) -> Result<Query, Error> {
    parse_with(query, &ParseOptions::default())
}

/// Parses `query`: syntax, then every check that does not depend on
/// parameter values, then lowering to the evaluation IR. Constant folding
/// runs under the default limits with no deadline; a server parsing
/// untrusted text uses [`parse_in`].
pub fn parse_with(query: &str, options: &ParseOptions) -> Result<Query, Error> {
    compile(query, options, &Folding::new(Limits::DEFAULT.query, None))
}

/// [`parse_with`] under the limits and deadline of `cx` (its other fields
/// are not read): constant folding is evaluation (`geo::intersects` of two
/// literals, `string::split` of one), so it is charged to the budget every
/// evaluation of the query then continues from, and stops at the deadline.
/// A fold over a limit is left to evaluation, which fails with it.
pub fn parse_in(query: &str, options: &ParseOptions, cx: &EvalContext) -> Result<Query, Error> {
    compile(
        query,
        options,
        &Folding::new(cx.limits, cx.deadline.clone()),
    )
}

fn compile(query: &str, options: &ParseOptions, folding: &Folding) -> Result<Query, Error> {
    let program = syntax::parse_in(query, options.version).map_err(|err| Error::Parse {
        kind: err.kind.parse_kind(),
        message: err.kind.to_string(),
        span: err.span.into(),
    })?;
    let mut pass = folding.start();
    let mut ir = lower::lower(&program, options, &mut pass)?;
    let facts = ir::query_facts(&mut ir);
    Ok(Query {
        reads: facts.reads,
        uses_clock: facts.uses_clock,
        uses_identity: facts.uses_identity,
        nodes: facts.nodes,
        ir,
        folded: pass.finish().mark(),
    })
}

#[cfg(test)]
mod tests {
    use super::parse;
    use crate::{Error, syntax};

    #[test]
    fn syntax_builds_the_ast() {
        let program = syntax::testing::parse("fn a::b($x) = $x{y}; *[_type == 'a']")
            .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(program.decls.len(), 1);
        assert_eq!(
            syntax::ast::sexpr::to_sexpr(&program.body),
            r#"(at * (== _type "a"))"#
        );
    }

    #[test]
    fn parse_errors_carry_byte_ranges() {
        match parse("*[a == ]") {
            Err(Error::Parse { message, span, .. }) => {
                assert_eq!(message, "expected an expression, found `]`");
                assert_eq!(span, 7..8);
            }
            other => panic!("unexpected {other:?}"),
        }
    }
}
