//! The function table: the single source of truth for every built-in
//! function's namespace, name, arity, mode, call site and purity.
//!
//! Lowering validates calls from it; `functions::*` dispatch on the typed
//! enum it maps to. Function-name strings appear nowhere else. Arities follow
//! groq-js `src/shared/functionRegistry.ts`; `geo::*`, `geo()` and `pt()`
//! follow the GROQ spec §14, since groq-js leaves them unconstrained.

use super::node::ContextKey;
use super::spec::{Arity, Func, FuncSpec, PipeSpec};
use crate::functions::{
    ArrayFunc, DateTimeFunc, DeltaFunc, DiffFunc, GeoFunc, GlobalFunc, MathFunc, PtFunc,
    ReleasesFunc, SanityFunc, StringFunc, UnsupportedFunc,
};
use crate::pipe::PipeFunc;
use crate::semantics::OrderRules;
use crate::{GroqVersion, Mode};

use Arity::{Any, AtLeast, Between, Exact};

const fn g(name: &'static str, func: GlobalFunc, arity: Arity) -> FuncSpec {
    FuncSpec::new("global", name, Func::Global(func), arity)
}

const fn unsupported(
    namespace: &'static str,
    name: &'static str,
    func: UnsupportedFunc,
    arity: Arity,
) -> FuncSpec {
    FuncSpec::new(namespace, name, Func::Unsupported(func), arity).impure()
}

/// Every built-in function. `(namespace, name)` is unique.
pub(crate) const FUNCS: &[FuncSpec] = &[
    g("coalesce", GlobalFunc::Coalesce, Any),
    g("count", GlobalFunc::Count, Exact(1)),
    g("dateTime", GlobalFunc::DateTime, Exact(1)),
    g("defined", GlobalFunc::Defined, Exact(1)).legacy(Func::Global(GlobalFunc::DefinedNonEmpty)),
    g("identity", GlobalFunc::Identity, Exact(0)).impure(),
    g("length", GlobalFunc::Length, Exact(1)),
    g("path", GlobalFunc::Path, Exact(1)),
    g("joinPaths", GlobalFunc::JoinPaths, Exact(2)).only_in_version(GroqVersion::Legacy),
    g("string", GlobalFunc::String, Exact(1)),
    g("references", GlobalFunc::References, AtLeast(1)).impure(),
    g("round", GlobalFunc::Round, Between(1, 2)),
    g("now", GlobalFunc::Now, Exact(0)).impure(),
    // groq-js `global.ts`: `_global.lower = string.lower`, same for upper.
    FuncSpec::new("global", "lower", Func::String(StringFunc::Lower), Exact(1)),
    FuncSpec::new("global", "upper", Func::String(StringFunc::Upper), Exact(1)),
    // Not folded: `score()` reads boost calls from its arguments.
    g("boost", GlobalFunc::Boost, Exact(2))
        .score_only()
        .impure(),
    g("select", GlobalFunc::Select, Any),
    g("before", GlobalFunc::Before, Exact(0)).reads(ContextKey::Before),
    g("after", GlobalFunc::After, Exact(0)).reads(ContextKey::After),
    unsupported("global", "anywhere", UnsupportedFunc::Anywhere, Exact(1)),
    FuncSpec::new("global", "geo", Func::Geo(GeoFunc::Geo), Exact(1)),
    FuncSpec::new("global", "pt", Func::Pt(PtFunc::Pt), Exact(1)),
    FuncSpec::new(
        "dateTime",
        "now",
        Func::DateTime(DateTimeFunc::Now),
        Exact(0),
    )
    .impure(),
    FuncSpec::new("string", "lower", Func::String(StringFunc::Lower), Exact(1)),
    FuncSpec::new("string", "upper", Func::String(StringFunc::Upper), Exact(1)),
    FuncSpec::new("string", "split", Func::String(StringFunc::Split), Exact(2)),
    FuncSpec::new(
        "string",
        "startsWith",
        Func::String(StringFunc::StartsWith),
        Exact(2),
    ),
    FuncSpec::new("array", "join", Func::Array(ArrayFunc::Join), Exact(2)),
    FuncSpec::new(
        "array",
        "compact",
        Func::Array(ArrayFunc::Compact),
        Exact(1),
    ),
    FuncSpec::new("array", "unique", Func::Array(ArrayFunc::Unique), Exact(1)),
    FuncSpec::new(
        "array",
        "intersects",
        Func::Array(ArrayFunc::Intersects),
        Exact(2),
    ),
    FuncSpec::new("math", "min", Func::Math(MathFunc::Min), Exact(1)),
    FuncSpec::new("math", "max", Func::Math(MathFunc::Max), Exact(1)),
    FuncSpec::new("math", "sum", Func::Math(MathFunc::Sum), Exact(1)),
    FuncSpec::new("math", "avg", Func::Math(MathFunc::Avg), Exact(1)),
    FuncSpec::new("pt", "text", Func::Pt(PtFunc::Text), Exact(1)),
    FuncSpec::new(
        "sanity",
        "projectId",
        Func::Sanity(SanityFunc::ProjectId),
        Any,
    )
    .impure(),
    FuncSpec::new("sanity", "dataset", Func::Sanity(SanityFunc::Dataset), Any).impure(),
    FuncSpec::new(
        "sanity",
        "versionOf",
        Func::Sanity(SanityFunc::VersionOf),
        Exact(1),
    )
    .impure(),
    FuncSpec::new(
        "sanity",
        "partOfRelease",
        Func::Sanity(SanityFunc::PartOfRelease),
        Exact(1),
    )
    .impure(),
    FuncSpec::new(
        "sanity",
        "partOfVariant",
        Func::Sanity(SanityFunc::PartOfVariant),
        Exact(1),
    )
    .impure(),
    FuncSpec::new(
        "releases",
        "all",
        Func::Releases(ReleasesFunc::All),
        Exact(0),
    )
    .impure(),
    FuncSpec::new("geo", "latLng", Func::Geo(GeoFunc::LatLng), Exact(2)),
    FuncSpec::new("geo", "contains", Func::Geo(GeoFunc::Contains), Exact(2)),
    FuncSpec::new(
        "geo",
        "intersects",
        Func::Geo(GeoFunc::Intersects),
        Exact(2),
    ),
    FuncSpec::new("geo", "distance", Func::Geo(GeoFunc::Distance), Exact(2)),
    FuncSpec::new(
        "diff",
        "changedAny",
        Func::Diff(DiffFunc::ChangedAny),
        Exact(3),
    )
    .selector(2)
    .impure(),
    FuncSpec::new(
        "diff",
        "changedOnly",
        Func::Diff(DiffFunc::ChangedOnly),
        Exact(3),
    )
    .selector(2)
    .impure(),
    FuncSpec::new("delta", "operation", Func::Delta(DeltaFunc::Operation), Any).impure(),
    FuncSpec::new(
        "delta",
        "changedAny",
        Func::Delta(DeltaFunc::ChangedAny),
        Exact(1),
    )
    .only_in(Mode::Delta)
    .selector(0)
    .impure(),
    FuncSpec::new(
        "delta",
        "changedOnly",
        Func::Delta(DeltaFunc::ChangedOnly),
        Exact(1),
    )
    .only_in(Mode::Delta)
    .selector(0)
    .impure(),
    unsupported("text", "query", UnsupportedFunc::TextQuery, Exact(1)),
    unsupported(
        "text",
        "semanticSimilarity",
        UnsupportedFunc::TextSemanticSimilarity,
        Exact(1),
    ),
    unsupported("media", "aspect", UnsupportedFunc::MediaAspect, Exact(2)),
    unsupported("documents", "get", UnsupportedFunc::DocumentsGet, Any),
    unsupported(
        "documents",
        "incomingRefCount",
        UnsupportedFunc::DocumentsIncomingRefCount,
        Any,
    ),
    unsupported(
        "documents",
        "incomingGlobalDocumentReferenceCount",
        UnsupportedFunc::DocumentsIncomingGlobalReferenceCount,
        Any,
    ),
    unsupported("user", "attributes", UnsupportedFunc::UserAttributes, Any),
];

/// Every pipe function (groq-js `pipeFunctionRegistry`).
pub(crate) const PIPE_FUNCS: &[PipeSpec] = &[
    PipeSpec {
        name: "order",
        func: PipeFunc::Order(OrderRules::Modern),
        arity: AtLeast(1),
    },
    PipeSpec {
        name: "score",
        func: PipeFunc::Score,
        arity: AtLeast(1),
    },
];

/// The function `namespace::name`.
pub(crate) fn resolve(namespace: &str, name: &str) -> Option<&'static FuncSpec> {
    FUNCS
        .iter()
        .find(|spec| spec.namespace == namespace && spec.name == name)
}

/// Whether any function lives in `namespace`.
pub(crate) fn namespace_exists(namespace: &str) -> bool {
    FUNCS.iter().any(|spec| spec.namespace == namespace)
}

/// The pipe function `name`.
pub(crate) fn resolve_pipe(name: &str) -> Option<&'static PipeSpec> {
    PIPE_FUNCS.iter().find(|spec| spec.name == name)
}

/// The first row for `func` (`lower`/`upper` have two rows; both agree on
/// everything but the namespace).
pub(crate) fn spec(func: Func) -> Option<&'static FuncSpec> {
    FUNCS.iter().find(|spec| spec.func == func)
}

#[cfg(test)]
mod tests {
    use super::{FUNCS, PIPE_FUNCS, resolve, resolve_pipe};
    use crate::Mode;
    use crate::functions::{GlobalFunc, StringFunc};
    use crate::ir::spec::{Arity, CallSite, Func};

    /// The function inventory of the M1b plan: `(namespace, name, arity)`,
    /// from groq-js `functionRegistry.ts` and the spec for `geo`/`pt`.
    const INVENTORY: &[(&str, &str, Arity)] = &[
        ("global", "coalesce", Arity::Any),
        ("global", "count", Arity::Exact(1)),
        ("global", "dateTime", Arity::Exact(1)),
        ("global", "defined", Arity::Exact(1)),
        ("global", "identity", Arity::Exact(0)),
        ("global", "length", Arity::Exact(1)),
        ("global", "path", Arity::Exact(1)),
        ("global", "joinPaths", Arity::Exact(2)),
        ("global", "string", Arity::Exact(1)),
        ("global", "references", Arity::AtLeast(1)),
        ("global", "round", Arity::Between(1, 2)),
        ("global", "now", Arity::Exact(0)),
        ("global", "lower", Arity::Exact(1)),
        ("global", "upper", Arity::Exact(1)),
        ("global", "boost", Arity::Exact(2)),
        ("global", "select", Arity::Any),
        ("global", "before", Arity::Exact(0)),
        ("global", "after", Arity::Exact(0)),
        ("global", "anywhere", Arity::Exact(1)),
        ("global", "geo", Arity::Exact(1)),
        ("global", "pt", Arity::Exact(1)),
        ("dateTime", "now", Arity::Exact(0)),
        ("string", "lower", Arity::Exact(1)),
        ("string", "upper", Arity::Exact(1)),
        ("string", "split", Arity::Exact(2)),
        ("string", "startsWith", Arity::Exact(2)),
        ("array", "join", Arity::Exact(2)),
        ("array", "compact", Arity::Exact(1)),
        ("array", "unique", Arity::Exact(1)),
        ("array", "intersects", Arity::Exact(2)),
        ("math", "min", Arity::Exact(1)),
        ("math", "max", Arity::Exact(1)),
        ("math", "sum", Arity::Exact(1)),
        ("math", "avg", Arity::Exact(1)),
        ("pt", "text", Arity::Exact(1)),
        ("sanity", "projectId", Arity::Any),
        ("sanity", "dataset", Arity::Any),
        ("sanity", "versionOf", Arity::Exact(1)),
        ("sanity", "partOfRelease", Arity::Exact(1)),
        ("sanity", "partOfVariant", Arity::Exact(1)),
        ("releases", "all", Arity::Exact(0)),
        ("geo", "latLng", Arity::Exact(2)),
        ("geo", "contains", Arity::Exact(2)),
        ("geo", "intersects", Arity::Exact(2)),
        ("geo", "distance", Arity::Exact(2)),
        ("diff", "changedAny", Arity::Exact(3)),
        ("diff", "changedOnly", Arity::Exact(3)),
        ("delta", "operation", Arity::Any),
        ("delta", "changedAny", Arity::Exact(1)),
        ("delta", "changedOnly", Arity::Exact(1)),
        ("text", "query", Arity::Exact(1)),
        ("text", "semanticSimilarity", Arity::Exact(1)),
        ("media", "aspect", Arity::Exact(2)),
        ("documents", "get", Arity::Any),
        ("documents", "incomingRefCount", Arity::Any),
        (
            "documents",
            "incomingGlobalDocumentReferenceCount",
            Arity::Any,
        ),
        ("user", "attributes", Arity::Any),
    ];

    #[test]
    fn every_inventory_row_resolves_with_its_arity() {
        for &(namespace, name, arity) in INVENTORY {
            let spec = resolve(namespace, name)
                .unwrap_or_else(|| panic!("{namespace}::{name} does not resolve"));
            assert_eq!(spec.arity, arity, "{namespace}::{name}");
        }
        assert_eq!(
            FUNCS.len(),
            INVENTORY.len(),
            "FUNCS has rows the inventory lacks"
        );
    }

    #[test]
    fn names_are_unique() {
        for (i, a) in FUNCS.iter().enumerate() {
            for b in &FUNCS[i + 1..] {
                assert!(
                    (a.namespace, a.name) != (b.namespace, b.name),
                    "{}::{} listed twice",
                    a.namespace,
                    a.name
                );
            }
        }
    }

    #[test]
    fn pipe_functions_resolve() {
        assert!(resolve_pipe("order").is_some());
        assert!(resolve_pipe("score").is_some());
        assert!(resolve_pipe("count").is_none());
        assert_eq!(PIPE_FUNCS.len(), 2);
        assert!(resolve("global", "score").is_none());
    }

    #[test]
    fn global_lower_and_upper_alias_the_string_functions() {
        let lower = resolve("global", "lower").map(|s| s.func);
        assert_eq!(lower, Some(Func::String(StringFunc::Lower)));
        assert_eq!(
            resolve("string", "lower").map(|s| s.func),
            Some(Func::String(StringFunc::Lower))
        );
    }

    #[test]
    fn modes_sites_and_purity() {
        let boost = resolve("global", "boost").map(|s| (s.site, s.pure));
        assert_eq!(boost, Some((CallSite::ScoreOnly, false)));
        assert_eq!(
            resolve("global", "before").and_then(|s| s.mode),
            Some(Mode::Delta)
        );
        assert_eq!(resolve("delta", "operation").and_then(|s| s.mode), None);
        assert_eq!(
            resolve("diff", "changedAny").and_then(|s| s.selector_arg),
            Some(2)
        );
        assert!(resolve("global", "now").is_some_and(|s| !s.pure));
        assert!(resolve("global", "count").is_some_and(|s| s.pure));
        assert_eq!(
            super::spec(Func::Global(GlobalFunc::Count)).map(|s| s.name),
            Some("count")
        );
    }

    #[test]
    fn arity_accepts() {
        assert!(Arity::Exact(1).accepts(1));
        assert!(!Arity::Exact(1).accepts(2));
        assert!(Arity::AtLeast(1).accepts(3));
        assert!(!Arity::AtLeast(1).accepts(0));
        assert!(Arity::Between(1, 2).accepts(2));
        assert!(!Arity::Between(1, 2).accepts(3));
        assert!(Arity::Any.accepts(0));
        assert_eq!(Arity::Between(1, 2).to_string(), "1 to 2");
    }
}
