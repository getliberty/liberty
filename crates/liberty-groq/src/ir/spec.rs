//! The shapes of the function table: resolved functions, arities, call
//! sites, and the row builders the table is written with.

use std::fmt;

use super::node::ContextKey;
use crate::functions::{
    ArrayFunc, DateTimeFunc, DeltaFunc, DiffFunc, GeoFunc, GlobalFunc, MathFunc, PtFunc,
    ReleasesFunc, SanityFunc, StringFunc, UnsupportedFunc,
};
use crate::pipe::PipeFunc;
use crate::{GroqVersion, Mode};

/// A resolved built-in function.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Func {
    Global(GlobalFunc),
    DateTime(DateTimeFunc),
    String(StringFunc),
    Array(ArrayFunc),
    Math(MathFunc),
    Pt(PtFunc),
    Sanity(SanityFunc),
    Releases(ReleasesFunc),
    Delta(DeltaFunc),
    Diff(DiffFunc),
    Geo(GeoFunc),
    Unsupported(UnsupportedFunc),
}

/// How many arguments a function takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Arity {
    /// Exactly this many.
    Exact(u8),
    /// This many or more.
    AtLeast(u8),
    /// Between the two, inclusive.
    Between(u8, u8),
    /// Any number.
    Any,
}

/// Where a call is allowed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CallSite {
    Anywhere,
    /// Only inside the arguments of `| score(…)` (`boost`).
    ScoreOnly,
}

/// One row of the function table (`FUNCS`).
#[derive(Debug)]
pub(crate) struct FuncSpec {
    pub(crate) namespace: &'static str,
    pub(crate) name: &'static str,
    pub(crate) func: Func,
    pub(crate) arity: Arity,
    /// `Some` when the function exists only in that mode.
    pub(crate) mode: Option<Mode>,
    pub(crate) site: CallSite,
    /// Whether a call with constant arguments may be folded at lowering time:
    /// its result depends on nothing but its arguments.
    pub(crate) pure: bool,
    /// The argument that is a `diff::` selector rather than an expression.
    pub(crate) selector_arg: Option<u8>,
    /// `Some` when the function exists only in that GROQ version.
    pub(crate) version: Option<GroqVersion>,
    /// What a legacy (`GroqVersion::Legacy`) call runs instead of `func`,
    /// when the two differ.
    pub(crate) legacy: Option<Func>,
    /// `Some` when a call reads this delta context instead of calling
    /// anything (`before()`, `after()`): lowering makes it a
    /// `NodeKind::Context`.
    pub(crate) context: Option<ContextKey>,
}

/// One pipe function (`base | name(args)`).
#[derive(Debug)]
pub(crate) struct PipeSpec {
    pub(crate) name: &'static str,
    pub(crate) func: PipeFunc,
    pub(crate) arity: Arity,
}

impl Arity {
    /// Whether a call with `count` arguments satisfies this arity.
    pub fn accepts(self, count: usize) -> bool {
        match self {
            Self::Exact(n) => count == usize::from(n),
            Self::AtLeast(n) => count >= usize::from(n),
            Self::Between(lo, hi) => (usize::from(lo)..=usize::from(hi)).contains(&count),
            Self::Any => true,
        }
    }
}

impl fmt::Display for Arity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Exact(n) => write!(f, "{n}"),
            Self::AtLeast(n) => write!(f, "at least {n}"),
            Self::Between(lo, hi) => write!(f, "{lo} to {hi}"),
            Self::Any => f.write_str("any number of"),
        }
    }
}

impl FuncSpec {
    /// A pure function callable anywhere in every mode.
    pub(super) const fn new(
        namespace: &'static str,
        name: &'static str,
        func: Func,
        arity: Arity,
    ) -> Self {
        Self {
            namespace,
            name,
            func,
            arity,
            mode: None,
            site: CallSite::Anywhere,
            pure: true,
            selector_arg: None,
            version: None,
            legacy: None,
            context: None,
        }
    }

    /// The function a call runs under `version`.
    pub(crate) fn func_in(&self, version: GroqVersion) -> Func {
        match (version, self.legacy) {
            (GroqVersion::Legacy, Some(legacy)) => legacy,
            _ => self.func,
        }
    }

    /// Whether the function exists in `version`.
    pub(crate) fn exists_in(&self, version: GroqVersion) -> bool {
        self.version.is_none_or(|only| only == version)
    }

    pub(super) const fn only_in_version(mut self, version: GroqVersion) -> Self {
        self.version = Some(version);
        self
    }

    pub(super) const fn legacy(mut self, func: Func) -> Self {
        self.legacy = Some(func);
        self
    }

    /// Its result depends on the evaluation context or the dataset.
    pub(super) const fn impure(mut self) -> Self {
        self.pure = false;
        self
    }

    pub(super) const fn only_in(mut self, mode: Mode) -> Self {
        self.mode = Some(mode);
        self
    }

    /// Reads the delta context `key` (`before()`, `after()`): only in delta
    /// mode, and impure.
    pub(super) const fn reads(mut self, key: ContextKey) -> Self {
        self.context = Some(key);
        self.only_in(Mode::Delta).impure()
    }

    pub(super) const fn score_only(mut self) -> Self {
        self.site = CallSite::ScoreOnly;
        self
    }

    pub(super) const fn selector(mut self, arg: u8) -> Self {
        self.selector_arg = Some(arg);
        self
    }
}
