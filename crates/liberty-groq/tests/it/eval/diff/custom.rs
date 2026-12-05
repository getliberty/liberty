//! Custom functions: inlining, arity, body rules, recursion and expansion
//! bounds. Written from groq-js `parser.ts` (`mapCustomFunction`,
//! `createFunctionDeclarationBuilder`) and `walk.ts`.

use liberty_core::{Limits, QueryLimits};
use liberty_groq::{
    Arity, Error, InlineLimits, LimitExceeded, ParseOptions, ValidationKind, parse, parse_with,
};
use serde_json::json;

use crate::harness::{self, eval};

fn rejected(query: &str) -> ValidationKind {
    harness::rejected(query).0
}

#[test]
fn custom_function_arity() {
    let decl = "fn foo::bar($baz) = $baz{name};";
    assert_eq!(
        rejected(&format!("{decl} foo::bar()")),
        ValidationKind::Arity {
            expected: Arity::Exact(1),
            got: 0
        }
    );
    assert_eq!(
        rejected(&format!("{decl} foo::bar(1, 2)")),
        ValidationKind::Arity {
            expected: Arity::Exact(1),
            got: 2
        }
    );
}

#[test]
fn custom_function_body_rules() {
    assert_eq!(
        rejected("fn foo::bar($baz) = $baz{'a': $baz}; foo::bar(1)"),
        ValidationKind::CustomParamUsedTwice
    );
    assert_eq!(
        rejected("fn foo::bar($baz) = $baz[]->{'a': {'b': [$baz]}}; foo::bar(1)"),
        ValidationKind::CustomParamUsedTwice
    );
    // `$p{…}` / `$p->{…}`: the projection body is level 0 (groq-js
    // `mapCustomFunction` walks it without the projection's level).
    assert_eq!(
        rejected("fn foo::bar($baz) = $baz{'a': ^.x}; foo::bar(1)"),
        ValidationKind::CustomParentEscapes
    );
    // `$p[]{…}`: the projection is nested in the map, so `^` is allowed once.
    assert_eq!(
        rejected("fn foo::bar($baz) = $baz[]{'a': ^.^.x}; foo::bar(1)"),
        ValidationKind::CustomParentEscapes
    );
    assert_eq!(
        rejected("fn foo::bar($baz) = $baz.x; foo::bar(1)"),
        ValidationKind::CustomBodyShape
    );
}

#[test]
fn recursive_custom_functions_are_rejected() {
    assert_eq!(
        rejected("fn a::f($x) = $x{'y': a::f(@)}; a::f(1)"),
        ValidationKind::CustomRecursion
    );
    assert_eq!(
        rejected("fn a::f($x) = $x{'y': a::g(@)}; fn a::g($x) = $x{'z': a::f(@)}; a::f(1)"),
        ValidationKind::CustomRecursion
    );
}

fn limit_error(query: &str) -> LimitExceeded {
    match parse(query) {
        Err(Error::Limit(limit)) => limit,
        other => panic!("expected a limit error, got {other:?}"),
    }
}

#[test]
fn custom_function_expansion_is_bounded() {
    // Each function calls the next twice: 2^20 bodies if inlined naively.
    let decls = (0..20)
        .map(|i| {
            format!(
                "fn a::f{i}($x) = $x{{'l': a::f{n}(@), 'r': a::f{n}(@)}};",
                n = i + 1
            )
        })
        .collect::<Vec<_>>()
        .concat();
    assert!(matches!(
        limit_error(&format!("{decls} fn a::f20($x) = $x{{v}}; a::f0(1)")),
        LimitExceeded::InlineExpansion { .. }
    ));
    // A large body inlined a few times is bounded by its size, not by the
    // number of bodies.
    let big = (0..40_000)
        .map(|i| format!("'k{i}': {i}"))
        .collect::<Vec<_>>()
        .join(",");
    let calls = (0..8)
        .map(|i| format!("'c{i}': a::f(@)"))
        .collect::<Vec<_>>()
        .join(",");
    assert!(matches!(
        limit_error(&format!("fn a::f($x) = $x{{{big}}}; {{'x': 1}}{{{calls}}}")),
        LimitExceeded::InlineExpansion { .. }
    ));
}

#[test]
fn custom_function_nesting_is_bounded() {
    let decls = (0..100)
        .map(|i| format!("fn a::f{i}($x) = $x{{'n': a::f{n}(@)}};", n = i + 1))
        .collect::<Vec<_>>()
        .concat();
    assert!(matches!(
        limit_error(&format!("{decls} fn a::f100($x) = $x{{v}}; a::f0(1)")),
        LimitExceeded::InlineDepth { limit: 32 }
    ));
}

#[test]
fn the_callers_compile_limits_apply() {
    let query = "fn a::f($x) = $x{'n': a::g(@)}; fn a::g($x) = $x{v}; a::f(1)";
    assert!(parse(query).is_ok());
    let tight = |limits| {
        let options = ParseOptions {
            inline: InlineLimits::from(limits),
            ..ParseOptions::default()
        };
        match parse_with(query, &options) {
            Err(Error::Limit(limit)) => limit,
            other => panic!("{other:?}"),
        }
    };
    let defaults = Limits::DEFAULT.query;
    assert_eq!(
        tight(QueryLimits {
            max_inline_depth: 1,
            ..defaults
        }),
        LimitExceeded::InlineDepth { limit: 1 }
    );
    assert_eq!(
        tight(QueryLimits {
            max_inlined_source_bytes: 4,
            ..defaults
        }),
        LimitExceeded::InlineExpansion { limit: 4 }
    );
}

#[test]
fn custom_functions_override_builtins_and_unknown_ones_fail() {
    assert_eq!(
        rejected("fn foo::bar($baz) = $baz{name}; foo::barrrr(1)"),
        ValidationKind::UnknownNamespace
    );
    assert_eq!(
        rejected("fn foo::bar($baz) = $baz{name}; foo::bar(nope())"),
        ValidationKind::UnknownFunction
    );
}

#[test]
fn custom_functions_inline_their_argument() {
    for (query, expected) in [
        (
            "fn a::f($x) = $x{b}; a::f({'b': 1, 'c': 2})",
            json!({"b": 1}),
        ),
        (
            "fn a::f($x) = $x[]{b}; a::f([{'b': 1}, {'b': 2}])",
            json!([{"b": 1}, {"b": 2}]),
        ),
        (
            "fn a::f($x) = $x{'n': a::g(c)}; fn a::g($y) = $y{d}; a::f({'c': {'d': 1, 'e': 2}})",
            json!({"n": {"d": 1}}),
        ),
    ] {
        assert_eq!(eval(query), expected, "{query}");
    }
}
