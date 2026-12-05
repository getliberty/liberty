//! Task `MG1a`: a deploy specification parsed, kept as sent, and built into an
//! executable schema; every refusal is a typed [`SpecError`].

use liberty_core::GraphqlLimits;
use liberty_graphql::{ApiSpec, ExecutableSchema, FilterShapeError, SpecError};

pub(crate) const BLOG: &str = include_str!("../specs/blog.json");

pub(crate) fn parse(text: &str) -> Result<ApiSpec, SpecError> {
    ApiSpec::parse(text, &GraphqlLimits::DEFAULT)
}

/// The blog spec with `from` replaced by `to` (exactly once).
fn edited(from: &str, to: &str) -> String {
    assert_eq!(
        BLOG.matches(from).count(),
        1,
        "fixture edit `{from}` must be unique"
    );
    BLOG.replacen(from, to, 1)
}

#[test]
fn spec_round_trips_as_sent() {
    let spec = parse(BLOG).expect("the blog spec parses");
    assert_eq!(
        spec.text(),
        BLOG,
        "the stored text is byte-for-byte what was sent"
    );
}

#[test]
fn blog_spec_builds() {
    let spec = parse(BLOG).expect("parses");
    let schema = ExecutableSchema::build(&spec).expect("builds");
    assert_eq!(schema.revision(), spec.revision());
}

#[test]
fn non_gen3_generation_is_validation_error() {
    let err = parse(&edited(
        r#""generation": "gen3""#,
        r#""generation": "gen2""#,
    ))
    .unwrap_err();
    assert!(
        matches!(&err, SpecError::Generation { found } if found == "gen2"),
        "{err:?}"
    );
    assert!(
        err.to_string().contains("gen3"),
        "the message names gen3: {err}"
    );
}

#[test]
fn invalid_spec_is_typed_validation_error() {
    let unknown_type = edited(
        r#"{"fieldName": "weight", "type": "Float"}"#,
        r#"{"fieldName": "weight", "type": "Weight"}"#,
    );
    let spec = parse(&unknown_type).expect("well-formed JSON of the model");
    let err = ExecutableSchema::build(&spec).unwrap_err();
    let SpecError::Invalid { path, problem } = &err else {
        panic!("{err:?}")
    };
    assert!(
        path.contains("Seo.weight"),
        "the path names the field: {path}"
    );
    assert!(
        problem.contains("Weight"),
        "the problem names the type: {problem}"
    );

    let not_the_model = parse(r#"{"generation": "gen3", "queries": 1}"#).unwrap_err();
    assert!(
        matches!(not_the_model, SpecError::Malformed { .. }),
        "{not_the_model:?}"
    );
}

#[test]
fn duplicate_field_is_invalid() {
    let dup = edited(
        r#"{"fieldName": "weight", "type": "Float"}"#,
        r#"{"fieldName": "weight", "type": "Float"}, {"fieldName": "weight", "type": "String"}"#,
    );
    let err = ExecutableSchema::build(&parse(&dup).expect("parses")).unwrap_err();
    assert!(matches!(err, SpecError::Invalid { .. }), "{err:?}");
}

#[test]
fn oversized_spec_is_refused() {
    let limits = GraphqlLimits {
        max_spec_bytes: BLOG.len() - 1,
        ..GraphqlLimits::DEFAULT
    };
    let err = ApiSpec::parse(BLOG, &limits).unwrap_err();
    assert!(
        matches!(err, SpecError::TooLarge { bytes, max } if bytes == BLOG.len() && max == BLOG.len() - 1),
        "{err:?}"
    );
    ApiSpec::parse(
        BLOG,
        &GraphqlLimits {
            max_spec_bytes: BLOG.len(),
            ..GraphqlLimits::DEFAULT
        },
    )
    .expect("at the limit");
}

#[test]
fn schema_revision_is_stable_across_parses() {
    let a = ExecutableSchema::build(&parse(BLOG).expect("parses")).expect("builds");
    let b = ExecutableSchema::build(&parse(BLOG).expect("parses")).expect("builds");
    assert_eq!(a.revision(), b.revision());
    let other = parse(&edited(r#""Use allPost""#, r#""Use allPosts""#)).expect("parses");
    assert_ne!(
        a.revision(),
        other.revision(),
        "another text is another revision"
    );
}

#[test]
fn crafted_filter_string_is_refused() {
    let crafted = [
        r#"_type == \"author\"] | order(_id)[0"#,
        r#"_type == \"author\" // comment"#,
        r#"_type == \"author\" || true"#,
        r#"_type == lower(\"author\")"#,
        r#"_type == \"author"#,
        r#"_type in [\"author\"] && true"#,
        r#"_type in [\"author\", 1]"#,
        r#"_id == \"author\""#,
    ];
    for filter in crafted {
        let text = edited(
            r#""filter": "_type == \"author\"""#,
            &format!(r#""filter": "{filter}""#),
        );
        let err = ExecutableSchema::build(&parse(&text).expect("JSON stays valid")).unwrap_err();
        assert!(
            matches!(&err, SpecError::UnsupportedFilter { query, .. } if query == "allAuthor"),
            "{filter}: {err:?}"
        );
    }
}

#[test]
fn refusals_echo_bounded_text() {
    let long_tag = "x".repeat(10_000);
    let text = edited(
        r#""filter": "_type == \"author\"""#,
        &format!(r#""filter": "_type == \"{long_tag}\" ""#),
    );
    let err = ExecutableSchema::build(&parse(&text).expect("parses")).unwrap_err();
    let SpecError::UnsupportedFilter { found, problem, .. } = &err else {
        panic!("{err:?}")
    };
    assert_eq!(found.chars().count(), 201, "200 characters and an ellipsis");
    assert!(
        matches!(problem, FilterShapeError::Literal { .. }),
        "{problem:?}"
    );
    assert!(err.to_string().len() < 1_000, "the message stays short");

    let field = r#"{"fieldName": "weight", "type": "Float"}"#;
    let duplicates = vec![field; 100].join(", ");
    let err =
        ExecutableSchema::build(&parse(&edited(field, &duplicates)).expect("parses")).unwrap_err();
    let SpecError::Invalid { problem, .. } = &err else {
        panic!("{err:?}")
    };
    assert!(
        problem.ends_with("more"),
        "the first 20 diagnostics, then a count: {problem}"
    );
    assert!(problem.matches("; ").count() == 20, "{problem}");
}

#[test]
fn unsupported_filter_says_why() {
    let text = edited(
        r#""filter": "_type == \"author\"""#,
        r#""filter": "_type == \"a\\q\"""#,
    );
    let err = ExecutableSchema::build(&parse(&text).expect("parses")).unwrap_err();
    let SpecError::UnsupportedFilter { problem, .. } = &err else {
        panic!("{err:?}")
    };
    let FilterShapeError::Literal { cause, .. } = problem else {
        panic!("{problem:?}")
    };
    assert!(
        cause.contains("escape"),
        "the JSON decoder's cause is kept: {cause}"
    );
}
