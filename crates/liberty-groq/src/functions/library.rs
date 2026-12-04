//! The function registry trait and the one dispatcher over [`Func`].

use super::diff::DiffLib;
use super::geo::{self, GeoArgs, GeoLib};
use super::{
    ArrayLib, DateTimeLib, DeltaLib, GlobalLib, MathLib, PtLib, ReleasesLib, SanityLib, StringLib,
    UnsupportedLib,
};
use crate::eval::{Evaluator, Scope};
use crate::ir::{Func, Node, spec};
use crate::source::DocumentSource;
use crate::syntax::Span;
use crate::value::Value;
use crate::{Error, Invariant};

/// A call site: the arguments as lazy nodes (a function evaluates or
/// streams only what it needs) and the scope they are evaluated in.
pub(crate) struct Call<'e, 'p> {
    pub(crate) args: &'e [Node],
    /// What lowering prepared from the constant arguments ([`prepare`]).
    pub(crate) prepared: Option<&'e Prepared>,
    pub(crate) scope: &'e Scope<'p>,
    pub(crate) span: Span,
}

impl<'e> Call<'e, '_> {
    /// The arguments as exactly `N` nodes. Lowering already checked the
    /// arity against the function table, so a mismatch is an internal
    /// invariant violation, reported with the function and call site.
    pub(crate) fn args<const N: usize>(&self) -> Result<&'e [Node; N], Error> {
        let exact = (self.args.len() == N).then(|| self.args.first_chunk::<N>());
        exact.flatten().ok_or_else(|| {
            Error::internal(
                Invariant::ArgumentCount {
                    expected: N,
                    got: self.args.len(),
                },
                self.span,
            )
        })
    }
}

/// One namespace's functions. Each namespace file has one zero-sized
/// `…Lib` implementing it.
pub(crate) trait Library {
    type Func: Copy + Eq + core::fmt::Debug + 'static;

    fn call<S: DocumentSource + ?Sized>(
        func: Self::Func,
        call: &Call<'_, '_>,
        ev: &mut Evaluator<'_, S>,
    ) -> Result<Value, Error>;
}

/// Work a function does once per query on its constant arguments, instead
/// of once per evaluation of the call.
#[derive(Debug)]
pub(crate) enum Prepared {
    Geo(GeoArgs),
}

/// What `func` prepares from `args` (some constant), if anything. Called by
/// `lower::fold` after folding the arguments.
pub(crate) fn prepare(func: Func, args: &[Node]) -> Option<Prepared> {
    match func {
        Func::Geo(f) => geo::prepare(f, args).map(Prepared::Geo),
        Func::Global(_)
        | Func::DateTime(_)
        | Func::String(_)
        | Func::Array(_)
        | Func::Math(_)
        | Func::Pt(_)
        | Func::Sanity(_)
        | Func::Releases(_)
        | Func::Delta(_)
        | Func::Diff(_)
        | Func::Unsupported(_) => None,
    }
}

/// Calls `func`: the only dispatcher from [`Func`] to a namespace.
pub(crate) fn call<S: DocumentSource + ?Sized>(
    func: Func,
    call: &Call<'_, '_>,
    ev: &mut Evaluator<'_, S>,
) -> Result<Value, Error> {
    // Lowering checked the arity against the function table.
    debug_assert!(spec(func).is_none_or(|spec| spec.arity.accepts(call.args.len())));
    match func {
        Func::Global(f) => GlobalLib::call(f, call, ev),
        Func::DateTime(f) => DateTimeLib::call(f, call, ev),
        Func::String(f) => StringLib::call(f, call, ev),
        Func::Array(f) => ArrayLib::call(f, call, ev),
        Func::Math(f) => MathLib::call(f, call, ev),
        Func::Pt(f) => PtLib::call(f, call, ev),
        Func::Sanity(f) => SanityLib::call(f, call, ev),
        Func::Releases(f) => ReleasesLib::call(f, call, ev),
        Func::Delta(f) => DeltaLib::call(f, call, ev),
        Func::Diff(f) => DiffLib::call(f, call, ev),
        Func::Geo(f) => GeoLib::call(f, call, ev),
        Func::Unsupported(f) => UnsupportedLib::call(f, call, ev),
    }
}
