//! The entry point: a whole query.

use super::cursor::Parser;
use crate::GroqVersion;
use crate::syntax::ast::Program;
use crate::syntax::error::SyntaxError;
use crate::syntax::lexer::tokenize;

/// Parses a query of `version`: custom function declarations, then one
/// expression.
pub(crate) fn parse_in(src: &str, version: GroqVersion) -> Result<Program, SyntaxError> {
    let lexed = tokenize(src)?;
    let mut parser = Parser::new(lexed.tokens, lexed.len.get(), version);
    let mut decls = Vec::new();
    while parser.at_func_decl() {
        decls.push(parser.func_decl()?);
    }
    let body = parser.plain_expr()?;
    if !parser.is_at_end() {
        return Err(parser.expected("an operator or the end of the query"));
    }
    Ok(Program { decls, body })
}

#[cfg(test)]
mod tests {
    use insta::assert_snapshot;

    use crate::syntax::ast::sexpr::program_to_sexpr;
    use crate::syntax::error::ErrorKind;
    use crate::syntax::testing::parse;

    fn sexpr(src: &str) -> String {
        match parse(src) {
            Ok(program) => program_to_sexpr(&program),
            Err(err) => panic!("{src:?}: {err} at {:?}", err.span),
        }
    }

    /// `"<message> @ <start>..<end>"` for a query that must fail.
    fn error(src: &str) -> String {
        match parse(src) {
            Ok(program) => panic!("{src:?} parsed as {}", program_to_sexpr(&program)),
            Err(err) => format!("{} @ {:?}", err, err.span),
        }
    }

    #[test]
    fn precedence() {
        assert_snapshot!(sexpr("a || b && c"), @"(|| a (&& b c))");
        assert_snapshot!(sexpr("a && b || c"), @"(|| (&& a b) c)");
        assert_snapshot!(sexpr("-2 ** 2"), @"(- (** 2 2))");
        assert_snapshot!(sexpr("2 ** 3 ** 2"), @"(** 2 (** 3 2))");
        assert_snapshot!(sexpr("2 ** -1 * 3"), @"(* (** 2 (- 1)) 3)");
        assert_snapshot!(sexpr("1 + 2 * 3 - 4 % 5"), @"(- (+ 1 (* 2 3)) (% 4 5))");
        assert_snapshot!(sexpr("!a == b"), @"(== (! a) b)");
        assert_snapshot!(sexpr("-a.b"), @"(- (. a b))");
        assert_snapshot!(sexpr("+a"), @"(+ a)");
        assert_snapshot!(sexpr("a == b && c in [1, 2]"), @"(&& (== a b) (in c [1 2]))");
        assert_snapshot!(sexpr("a != b || c <= d && e >= f"), @"(|| (!= a b) (&& (<= c d) (>= e f)))");
        assert_snapshot!(sexpr("title match 'wo*' && x < 2"), @r#"(&& (match title "wo*") (< x 2))"#);
        assert_snapshot!(sexpr("a | order(b) | score(c)"), @"(| (| a (order b)) (score c))");
        assert_snapshot!(sexpr("!a | order(b)"), @"(! (| a (order b)))");
        assert_snapshot!(sexpr("x in 1..5"), @"(in x (.. 1 5))");
        assert_snapshot!(sexpr("x in (1...5) && y"), @"(&& (in x (... 1 5)) y)");
        assert_snapshot!(sexpr("x in ($a)"), @"(in x $a)");
        assert_snapshot!(sexpr("x | order(a + b asc)"), @"(| x (order (asc (+ a b))))");
        assert_snapshot!(sexpr("x | order(a == b desc)"), @"(| x (order (desc (== a b))))");
    }

    #[test]
    fn pipe_functions_and_calls() {
        assert_snapshot!(
            sexpr("*[a > 1] | order(a desc, b asc)[0..9]"),
            @"(slice (| (at * (> a 1)) (order (desc a) (asc b))) (.. 0 9))"
        );
        assert_snapshot!(sexpr("count(*[defined(x)],)"), @"(count (at * (defined x)))");
        assert_snapshot!(sexpr("pt::text(body)"), @"(pt::text body)");
        assert_snapshot!(sexpr("geo:: distance(a, b)"), @"(geo::distance a b)");
        assert_snapshot!(sexpr("now()"), @"(now)");
        assert_snapshot!(sexpr("select(a => 1, b > 2 => 3, 4)"), @"(select (=> a 1) (=> (> b 2) 3) 4)");
        assert_snapshot!(
            sexpr("*[_type == 'p'] | score(boost(a match 'x', 2))"),
            @r#"(| (at * (== _type "p")) (score (boost (match a "x") 2)))"#
        );
    }

    #[test]
    fn traversal_chains() {
        assert_snapshot!(
            sexpr(r#"*[_type == "a"][0...2]{title, "x": y->z}"#),
            @r#"(project (slice (at * (== _type "a")) (... 0 2)) {title, "x": (-> y z)})"#
        );
        assert_snapshot!(sexpr("a[]->b.c[0]"), @"(at (. (-> ([] a) b) c) 0)");
        assert_snapshot!(sexpr("^.^.name"), @"(. ^.^ name)");
        assert_snapshot!(error("^ . ^"), @"expected an attribute name after `.`, found `^` @ 4..5");
        assert_snapshot!(sexpr("@.x[$i]"), @"(at (. @ x) $i)");
        assert_snapshot!(sexpr("a|{b}"), @"(project a {b})");
        assert_snapshot!(sexpr("a-> {b}"), @"(project (-> a) {b})");
        assert_snapshot!(sexpr("a.(b, c.d)"), @"(nested a (tuple b (. c d)))");
        assert_snapshot!(sexpr("a.(b)"), @"(nested a (group b))");
        assert_snapshot!(sexpr("(a)[0]"), @"(at (group a) 0)");
        assert_snapshot!(sexpr("a[-1]"), @"(at a (- 1))");
        assert_snapshot!(sexpr("a[\"k\"]"), @r#"(at a "k")"#);
        assert_snapshot!(sexpr("1.x"), @"(. 1 x)");
    }

    #[test]
    fn literals_arrays_and_objects() {
        assert_snapshot!(
            sexpr("[null, true, false, 1.5, 1e3, 'x', [], {}]"),
            @r#"[null true false 1.5 1000 "x" [] {}]"#
        );
        assert_snapshot!(sexpr("[...a, b,]"), @"[...a b]");
        assert_snapshot!(
            sexpr(r#"{..., "a": 1, b, ...c, d > 1 => {e}, }"#),
            @r#"{..., "a": 1, b, ...c, (> d 1) => {e}}"#
        );
        assert_snapshot!(sexpr(r#"{"a" + "b"}"#), @r#"{(+ "a" "b")}"#);
        assert_snapshot!(sexpr("*{...^.x}"), @"(project * {...(. ^ x)})");
        assert_snapshot!(sexpr(r#""aé""#), @r#""aé""#);
    }

    #[test]
    fn function_declarations() {
        assert_snapshot!(
            sexpr("fn ns::f($a) = $a{b}; fn x :: y ( $b ) = $b[]->{c}; ns::f(x)"),
            @r"
        (fn ns::f ($a) (project $a {b}))
        (fn x::y ($b) (project (-> ([] $b)) {c}))
        (ns::f x)
        "
        );
        // `fn` is only a keyword when a declaration follows.
        assert_snapshot!(sexpr("fn"), @"fn");
        assert_snapshot!(sexpr("fn == 1"), @"(== fn 1)");
    }

    #[test]
    fn non_associative_comparisons() {
        assert_snapshot!(
            error("a == b == c"),
            @"comparison operators are non-associative; add parentheses around one side of `==` @ 7..9"
        );
        assert_snapshot!(
            error("a < b in c"),
            @"comparison operators are non-associative; add parentheses around one side of `in` @ 6..8"
        );
        assert_snapshot!(sexpr("(a == b) == c"), @"(== (group (== a b)) c)");
    }

    #[test]
    fn errors_have_precise_spans() {
        assert_snapshot!(error("1 => 2"), @"`=>` is only allowed as a function argument or an object entry @ 0..6");
        assert_snapshot!(error(r#""a" .. "b""#), @"expected an operator or the end of the query, found `..` @ 4..6");
        assert_snapshot!(error("3 in (1 + (2 .. 3))"), @"expected `)` or `,`, found `..` @ 13..15");
        assert_snapshot!(error("(2 in 1) .. 4"), @"expected an operator or the end of the query, found `..` @ 9..11");
        assert_snapshot!(
            error("[1, true] | order(@ && true asc)"),
            @"`asc` is only allowed as an argument of a pipe function such as `order()` @ 23..31"
        );
        assert_snapshot!(
            error("[1, true] | order(@ && (true asc))"),
            @"`asc` is only allowed as an argument of a pipe function such as `order()` @ 24..32"
        );
        assert_snapshot!(
            error("order(a desc)"),
            @"`desc` is only allowed as an argument of a pipe function such as `order()` @ 6..12"
        );
        assert_snapshot!(
            error("select(true || (true => false))"),
            @"`=>` is only allowed as a function argument or an object entry @ 16..29"
        );
        assert_snapshot!(error("*["), @"expected an expression, found end of query @ 2..2");
        assert_snapshot!(error("*[a"), @"expected `]`, `..` or `...`, found end of query @ 3..3");
        assert_snapshot!(error("count (x)"), @"expected an operator or the end of the query, found `(` @ 6..7");
        assert_snapshot!(error("a | order"), @"expected `(` or `::` directly after the function name, found end of query @ 9..9");
        assert_snapshot!(error("a | order (b)"), @"expected `(` or `::` directly after the function name, found `(` @ 10..11");
        assert_snapshot!(error("a | 1"), @"expected a pipe function name after `|`, found number @ 4..5");
        assert_snapshot!(error("a."), @"expected an attribute name after `.`, found end of query @ 2..2");
        assert_snapshot!(error(".5"), @"expected an expression, found `.` @ 0..1");
        assert_snapshot!(error("{a: 1}"), @"expected `,` or `}` in object, found `:` @ 2..3");
        assert_snapshot!(error("[1 2]"), @"expected `,` or `]` in array, found number @ 3..4");
        assert_snapshot!(error("(a, )"), @"expected an expression, found `)` @ 4..5");
        assert_snapshot!(error("()"), @"expected an expression, found `)` @ 1..2");
        assert_snapshot!(error("f(a b)"), @"expected `,` or `)` after function argument, found identifier @ 4..5");
        assert_snapshot!(error("fn a::b($x) = $x"), @"expected `;` after the function body, found end of query @ 16..16");
        assert_snapshot!(error("fn a::b(x) = x;"), @"expected a `$parameter`, found identifier @ 8..9");
        assert_snapshot!(error("fn a::b() = 1;"), @"expected a `$parameter`, found `)` @ 8..9");
        assert_snapshot!(
            error("fn a::b($x, $y) = $x;"),
            @"expected `)`; custom functions take exactly one parameter, found `,` @ 10..11"
        );
        assert_snapshot!(error("fn a($x) = $x; 1"), @"expected `::` after the namespace, found `(` @ 4..5");
        assert_snapshot!(error("a ="), @"expected an operator or the end of the query, found `=` @ 2..3");
        assert_snapshot!(error("x in (1..2"), @"expected `)` after `in (..`, found end of query @ 10..10");
        assert_snapshot!(error("'abc"), @"unterminated string literal @ 0..4");
    }

    #[test]
    fn nesting_is_bounded() {
        let ok = format!("{}1{}", "(".repeat(100), ")".repeat(100));
        assert!(parse(&ok).is_ok());
        for src in [
            format!("{}1{}", "(".repeat(100_000), ")".repeat(100_000)),
            format!("{}1", "-".repeat(100_000)),
            format!("{}1", "[".repeat(100_000)),
            "{\"a\":".repeat(100_000),
        ] {
            let err = parse(&src).err().map(|e| e.kind);
            assert_eq!(err, Some(ErrorKind::TooDeep(128)));
        }
        // Loop-built chains may be long, but not unbounded.
        assert!(parse(&format!("a{}", " || a".repeat(1000))).is_ok());
        assert!(parse(&format!("a{}", ".b[0]".repeat(500))).is_ok());
        // Close to the limit, the tree still drops without overflowing a test thread's stack.
        assert!(parse(&format!("a{}", ".b".repeat(2000))).is_ok());
        for src in [
            format!("a{}", ".b".repeat(100_000)),
            format!("1{}", " + 1".repeat(100_000)),
            format!("{}a{}", "-(".repeat(30), ".c".repeat(3000)),
        ] {
            let err = parse(&src).err().map(|e| e.kind);
            assert_eq!(err, Some(ErrorKind::TooDeep(2048)));
        }
    }

    /// Parses `src` without panicking; a rejection points inside it.
    fn parses_or_points_inside(src: &str) -> Result<(), proptest::test_runner::TestCaseError> {
        if let Err(err) = parse(src) {
            proptest::prop_assert!(err.span.start <= err.span.end);
            proptest::prop_assert!(err.span.end as usize <= src.len());
        }
        Ok(())
    }

    proptest::proptest! {
        #[test]
        fn arbitrary_input_never_panics(src in "\\PC{0,80}") {
            parses_or_points_inside(&src)?;
        }

        #[test]
        fn grammar_soup_never_panics(
            src in "([-+*/%=!<>&|.,:;()\\[\\]{}@^$\"'a-z0-9 ]|in |match |asc|desc|fn |::|=>|->|\\.\\.\\.){0,60}"
        ) {
            parses_or_points_inside(&src)?;
        }
    }
}
