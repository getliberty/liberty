//! What a parse depends on: the mode, the GROQ dialect and the lowering
//! switches ([`ParseOptions`]).

use liberty_core::{ApiVersion, Limits, Policy, QueryLimits};

/// The GROQ specification version this engine implements.
pub const SPEC_VERSION: semver::Version = semver::Version::new(1, 2, 0);

/// Query parameters (`$name`), keyed without the dollar sign.
pub type Params = serde_json::Map<String, serde_json::Value>;

/// Which functions a query may call.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Mode {
    /// Ordinary queries.
    #[default]
    Normal,
    /// Listener filters and webhook rules (`crate::delta`): enables
    /// `before()`, `after()` and `delta::*`.
    Delta,
}

/// Which GROQ specification a query follows. Chosen once per query from the
/// request's API version ([`GroqVersion::for_api`]); lowering picks the
/// rules of that version, so evaluation never checks it again.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum GroqVersion {
    /// GROQ `0.1`, served to old API versions ([`Policy::LegacyGroq`]).
    Legacy,
    /// GROQ 1.x: [`SPEC_VERSION`].
    #[default]
    Modern,
}

impl GroqVersion {
    /// The GROQ version a request made with `api` is served.
    pub fn for_api(api: ApiVersion) -> Self {
        if Policy::LegacyGroq.applies(api) {
            Self::Legacy
        } else {
            Self::Modern
        }
    }

    /// The specification version this dialect implements.
    pub const fn spec_version(self) -> semver::Version {
        match self {
            Self::Legacy => semver::Version::new(0, 1, 0),
            Self::Modern => SPEC_VERSION,
        }
    }
}

/// Options for [`parse_with`]. Part of what a parsed query depends on: a
/// cache of parsed queries keys on them too ([`QueryCache`](crate::QueryCache)).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ParseOptions {
    pub mode: Mode,
    pub version: GroqVersion,
    /// The only limits a parsed query depends on; evaluation takes the rest
    /// from the [`EvalContext`](crate::EvalContext).
    pub inline: InlineLimits,
    pub sharing: Sharing,
    pub indexing: Indexing,
}

impl ParseOptions {
    /// The options of `mode` in the GROQ dialect `api` is served
    /// ([`GroqVersion::for_api`]), the rest default: how every endpoint,
    /// listener filter and webhook rule compiles a text.
    pub fn for_api(mode: Mode, api: ApiVersion) -> Self {
        Self {
            mode,
            version: GroqVersion::for_api(api),
            ..Self::default()
        }
    }
}

impl Default for ParseOptions {
    fn default() -> Self {
        Self {
            mode: Mode::default(),
            version: GroqVersion::default(),
            inline: Limits::DEFAULT.query.into(),
            sharing: Sharing::default(),
            indexing: Indexing::default(),
        }
    }
}

/// The bounds lowering enforces while inlining custom (`fn`) functions: a
/// view of the two [`QueryLimits`] fields lowering reads, so a parse cannot
/// be handed evaluation limits it would ignore.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct InlineLimits {
    /// [`QueryLimits::max_inline_depth`].
    pub max_depth: u32,
    /// [`QueryLimits::max_inlined_source_bytes`].
    pub max_source_bytes: u32,
}

impl From<QueryLimits> for InlineLimits {
    fn from(limits: QueryLimits) -> Self {
        Self {
            max_depth: limits.max_inline_depth,
            max_source_bytes: limits.max_inlined_source_bytes,
        }
    }
}

/// Whether lowering shares what does not change per element
/// (`lower::hoist`): a subquery that reads no scope is evaluated once per
/// query instead of once per element, and a filter predicate's part that
/// reads no `@` once per evaluation of the filter (`eval::join`). The
/// result is the same either way (every suite query is checked both ways,
/// `tests/it/suite_sharing.rs`); only the work differs. `Off` exists for
/// that check and for measuring.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Sharing {
    #[default]
    On,
    Off,
}

/// Whether a `*[…]` filter evaluated per element of an enclosing
/// traversal runs as a hash join: its conjuncts that read only `@`
/// restrict the documents once per evaluation, and those relating `@` to
/// `^` (`_id == ^.ref`, `references(^._id)`, `^.name == title + " C"`)
/// are looked up in an index built once, instead of scanning every
/// document per element (`eval::join`). The result is the same either way
/// (checked both ways, `tests/it/properties/joins.rs`,
/// `suite_sharing.rs`); only the work differs. `Off` exists for that check
/// and for measuring.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Indexing {
    #[default]
    On,
    Off,
}
