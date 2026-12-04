//! The cost case of every registered function: which large shared
//! parameter its probe calls it on, or why its work does not grow.

use super::elem::Elem;

/// The cost case of one function.
pub(super) enum Case {
    /// One probe per argument position, in order: `Exact(n)` has `n`,
    /// `Between(_, n)` has `n`, `AtLeast(n)` has `n + 1` (the last covers
    /// the repeated tail).
    Args(&'static [Arg]),
    /// The function's work does not grow with its input: why.
    Constant(&'static str),
}

/// The probe of one argument position. Its call has `@` in that argument
/// and in no other; another argument may name the same shared parameter,
/// so that a small other argument cannot hide the work.
pub(super) enum Arg {
    /// `count([$p, …][(expr) != 0])`: `expr` per element, `@` the element.
    Filter(Elem, &'static str),
    /// `count([$p, …] pipe)`.
    Pipe(Elem, &'static str),
    /// The work of this argument does not grow with it: why.
    Constant(&'static str),
}

use Arg::{Filter, Pipe};
use Case::{Args, Constant};
use Elem::{Block, Doc, Numbers, Polygon, Text, VariantDoc};

const NO_ARGUMENTS: Case = Constant("takes no arguments");
const UNSUPPORTED: Case = Constant("unsupported: an error before any work");
const DELTA_ONLY: Case = Constant(
    "delta mode only, on the caller's before/after: the comparison is \
     diff::changedAny's, probed below",
);
const SELECTOR: Arg = Arg::Constant("a selector: a path from the query text, not a value");

/// `(namespace, name, case)` for every row of `FUNCS`.
pub(super) const CASES: &[(&str, &str, Case)] = &[
    (
        "global",
        "coalesce",
        Constant("returns an argument as it is: shared, not copied"),
    ),
    ("global", "count", Args(&[Filter(Numbers, "count(@)")])),
    ("global", "dateTime", Args(&[Filter(Text, "dateTime(@)")])),
    (
        "global",
        "defined",
        Constant("a null or emptiness check: O(1)"),
    ),
    ("global", "identity", NO_ARGUMENTS),
    ("global", "length", Args(&[Filter(Text, "length(@)")])),
    ("global", "path", Args(&[Filter(Text, "path(@)")])),
    (
        "global",
        "joinPaths",
        Args(&[
            Filter(Text, "joinPaths(@, 'a')"),
            Filter(Text, "joinPaths('a', @)"),
        ]),
    ),
    (
        "global",
        "string",
        Constant("a string is returned as it is (shared); a scalar formats to at most 32 bytes"),
    ),
    (
        "global",
        "references",
        Args(&[
            Filter(Numbers, "references(@)"),
            Filter(Numbers, "references('x', @)"),
        ]),
    ),
    ("global", "round", Constant("numbers only: O(1)")),
    ("global", "now", NO_ARGUMENTS),
    ("global", "lower", Args(&[Filter(Text, "lower(@)")])),
    ("global", "upper", Args(&[Filter(Text, "upper(@)")])),
    (
        "global",
        "boost",
        Args(&[
            Pipe(Doc, "| score(boost(@._id match @._id, 1))"),
            Arg::Constant("the boost factor: a number, O(1)"),
        ]),
    ),
    (
        "global",
        "select",
        Constant("lowered to conditionals before evaluation"),
    ),
    ("global", "before", NO_ARGUMENTS),
    ("global", "after", NO_ARGUMENTS),
    ("global", "anywhere", UNSUPPORTED),
    ("global", "geo", Args(&[Filter(Polygon, "geo(@)")])),
    ("global", "pt", Args(&[Filter(Numbers, "pt(@)")])),
    ("dateTime", "now", NO_ARGUMENTS),
    ("string", "lower", Args(&[Filter(Text, "string::lower(@)")])),
    ("string", "upper", Args(&[Filter(Text, "string::upper(@)")])),
    (
        "string",
        "split",
        Args(&[
            Filter(Text, "string::split(@, '')"),
            Filter(Text, "string::split('a', @)"),
        ]),
    ),
    (
        "string",
        "startsWith",
        Args(&[
            Filter(Text, "string::startsWith(@, $text)"),
            Filter(Text, "string::startsWith($text, @)"),
        ]),
    ),
    (
        "array",
        "join",
        Args(&[
            Filter(Numbers, "array::join(@, ',')"),
            Filter(Text, "array::join(['a', 'b'], @)"),
        ]),
    ),
    (
        "array",
        "compact",
        Args(&[Filter(Numbers, "array::compact(@)")]),
    ),
    (
        "array",
        "unique",
        Args(&[Filter(Numbers, "array::unique(@)")]),
    ),
    (
        "array",
        "intersects",
        Args(&[
            Filter(Numbers, "array::intersects(@, [1])"),
            Filter(Numbers, "array::intersects([1], @)"),
        ]),
    ),
    ("math", "min", Args(&[Filter(Numbers, "math::min(@)")])),
    ("math", "max", Args(&[Filter(Numbers, "math::max(@)")])),
    ("math", "sum", Args(&[Filter(Numbers, "math::sum(@)")])),
    ("math", "avg", Args(&[Filter(Numbers, "math::avg(@)")])),
    ("pt", "text", Args(&[Filter(Block, "pt::text(@)")])),
    ("sanity", "projectId", NO_ARGUMENTS),
    ("sanity", "dataset", NO_ARGUMENTS),
    (
        "sanity",
        "versionOf",
        Args(&[Filter(Doc, "sanity::versionOf(@._id)")]),
    ),
    (
        "sanity",
        "partOfRelease",
        Args(&[Filter(Doc, "sanity::partOfRelease(@._id)")]),
    ),
    (
        "sanity",
        "partOfVariant",
        Args(&[Filter(
            VariantDoc,
            "sanity::partOfVariant(@._system.variants[0]._ref)",
        )]),
    ),
    ("releases", "all", NO_ARGUMENTS),
    ("geo", "latLng", Constant("two numbers: O(1)")),
    (
        "geo",
        "contains",
        Args(&[
            Filter(Polygon, "geo::contains(@, $polygon)"),
            Filter(Polygon, "geo::contains($polygon, @)"),
        ]),
    ),
    (
        "geo",
        "intersects",
        Args(&[
            Filter(Polygon, "geo::intersects(@, $polygon)"),
            Filter(Polygon, "geo::intersects($polygon, @)"),
        ]),
    ),
    (
        "geo",
        "distance",
        Args(&[
            Filter(Polygon, "geo::distance(@, $polygon)"),
            Filter(Polygon, "geo::distance($polygon, @)"),
        ]),
    ),
    (
        "diff",
        "changedAny",
        Args(&[
            Filter(Doc, "diff::changedAny(@, $doc, _id)"),
            Filter(Doc, "diff::changedAny($doc, @, _id)"),
            SELECTOR,
        ]),
    ),
    (
        "diff",
        "changedOnly",
        Args(&[
            Filter(Doc, "diff::changedOnly(@, $doc, _id)"),
            Filter(Doc, "diff::changedOnly($doc, @, _id)"),
            SELECTOR,
        ]),
    ),
    ("delta", "operation", NO_ARGUMENTS),
    ("delta", "changedAny", DELTA_ONLY),
    ("delta", "changedOnly", DELTA_ONLY),
    ("text", "query", UNSUPPORTED),
    ("text", "semanticSimilarity", UNSUPPORTED),
    ("media", "aspect", UNSUPPORTED),
    ("documents", "get", UNSUPPORTED),
    ("documents", "incomingRefCount", UNSUPPORTED),
    (
        "documents",
        "incomingGlobalDocumentReferenceCount",
        UNSUPPORTED,
    ),
    ("user", "attributes", UNSUPPORTED),
];

/// `(name, case)` for every row of `PIPE_FUNCS`.
pub(super) const PIPE_CASES: &[(&str, Case)] = &[
    (
        "order",
        Args(&[Pipe(Text, "| order(@)"), Pipe(Text, "| order(1, @)")]),
    ),
    (
        "score",
        Args(&[
            Pipe(Doc, "| score(@._id match @._id)"),
            Pipe(Doc, "| score(true, @._id match @._id)"),
        ]),
    ),
];
