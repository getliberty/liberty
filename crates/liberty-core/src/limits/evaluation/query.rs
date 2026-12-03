//! Budgets of GROQ queries and patches, and their defaults
//! ([`QueryLimits::DEFAULT`], [`PatchLimits::DEFAULT`]); the fixed bounds
//! of the GROQ grammar ([`GroqGrammar`]).

use super::EvaluationMemory;

/// Bounds of the GROQ grammar and its values. Constants, never configured:
/// they decide what a query text or a value means (a deeper collection is
/// not a geo value, a longer `match` term is truncated) or bound the
/// parser's stack, so a configured value would change results or crash
/// the process instead of failing a budget. Only the code that enforces
/// each reads it; budgets a request may be configured with are
/// [`QueryLimits`].
#[derive(Debug)]
pub enum GroqGrammar {}

impl GroqGrammar {
    /// Parser recursion: nested groups, arrays, objects, calls and
    /// operator right-hand sides. groq-js has no limit; this bounds the
    /// parser's stack.
    pub const MAX_PARSE_DEPTH: u32 = 128;
    /// Height of the syntax tree, which also grows through loops
    /// (`a || b || …`, `a.b.c…`); bounds every recursive walk of the tree,
    /// `Drop` included, while leaving room for long generated chains.
    pub const MAX_TREE_HEIGHT: u32 = 2048;
    /// Nesting of `GeoJSON` `GeometryCollection`s; deeper input is not a geo
    /// value.
    pub const MAX_GEO_COLLECTION_DEPTH: u32 = 32;
    /// UTF-16 code units of one `match` term; longer terms are truncated
    /// to this length.
    pub const MAX_MATCH_TERM_LENGTH: usize = 1024;
}

/// Budgets of one GROQ query: each is read from the value a request is
/// evaluated with, so a server may configure it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct QueryLimits {
    /// Evaluation steps: one per expression evaluated and one per document
    /// scanned. A billion is minutes of work, never a normal query.
    pub max_steps: u64,
    /// Values materialised into result arrays and objects.
    pub max_output_values: u64,
    /// Bytes one evaluation may hold, by what holds them (SEC-1), which the
    /// server derives from the host. `output` bounds what it built at once
    /// and, separately, its result serialised as JSON: built bytes are
    /// text (strings made by `+`, `array::join`, `pt::text`, `lower`, …)
    /// plus a fixed size per materialised value (its slot and reference
    /// counts), charged before they are allocated and released with the
    /// values that hold them; constants folded while compiling count too.
    /// Sanity's own response limit is unrecorded.
    pub memory: EvaluationMemory,
    /// Nesting depth of custom (`fn`) function calls.
    pub max_inline_depth: u32,
    /// Source bytes of custom function bodies one lowering pass may inline
    /// in total: a body that calls the next function twice doubles the
    /// expansion per level, so depth alone does not bound it. A body's
    /// source length bounds its tree (every expression spans at least one
    /// byte and lowers to a few IR nodes), so 256 KiB is a few hundred
    /// thousand IR nodes at most.
    pub max_inlined_source_bytes: u32,
}

impl QueryLimits {
    /// The defaults (`Limits::DEFAULT.query`).
    pub const DEFAULT: Self = Self {
        max_steps: 1_000_000_000,
        max_output_values: 10_000_000,
        memory: EvaluationMemory::DEFAULT,
        max_inline_depth: 32,
        max_inlined_source_bytes: 256 * 1024,
    };
}

/// Budgets of applying one patch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PatchLimits {
    /// Units of work: one per value visited, descender stepped, filter
    /// tested or index expanded. Ordinary patches use a few thousand; this
    /// stops a small patch (a huge range, or `@sanity/mutator`'s quadratic
    /// repeat of range leads) with an error.
    pub max_work: u64,
    /// Indices one range may expand to. `@sanity/mutator` has no limit (it
    /// runs out of memory instead).
    pub max_range_indices: usize,
    /// Nesting of unions and recursive descents in one patch path.
    pub max_path_depth: usize,
    /// Steps of Myers' algorithm one `diffMatchPatch` text diff may take
    /// before it settles for delete + insert on what is left.
    pub max_text_diff_steps: u64,
}

impl PatchLimits {
    /// The defaults (`Limits::DEFAULT.patch`).
    pub const DEFAULT: Self = Self {
        max_work: 1 << 22,
        max_range_indices: 1_000_000,
        max_path_depth: 128,
        max_text_diff_steps: 1 << 21,
    };
}
