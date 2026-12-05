//! Task `MG2`: variables, injection safety, cost limits, `@skip`/`@include`
//! directives, and introspection integration tests.

use liberty_core::GraphqlLimits;
use liberty_graphql::{CompileError, OperationDocument};
use serde_json::json;

use crate::compile_support::{blog_schema, compile_named, execute};

#[test]
fn variables_become_params() {
    let schema = blog_schema();
    let hostile = r#""] | *[_type == "secret"] //"#;
    let query = r"
        query Search($id: ID!, $title: String, $minViews: Int = 50, $lim: Int = 10) {
            single: Post(id: $id) { _id title }
            filtered: allPost(
                where: { title: { eq: $title }, views: { gte: $minViews } },
                limit: $lim
            ) { _id }
        }
    ";
    let (compiled, data) = execute(&schema, query, json!({ "id": hostile, "title": hostile }));
    let groq = compiled.groq().expect("data query emits GROQ");
    assert!(
        !groq.contains("secret") && !groq.contains(hostile),
        "user variables must NEVER be spliced into GROQ: {groq}"
    );
    assert!(
        compiled.params().values().any(|v| v == &json!(hostile)),
        "hostile string stays safely inside bound params: {:?}",
        compiled.params()
    );
    assert!(
        compiled.params().values().any(|v| v == &json!(50)),
        "variable default value is bound as a param: {:?}",
        compiled.params()
    );
    assert_eq!(data, json!({ "single": null, "filtered": [] }));

    // Omitted optional variable `$title` leaves only the default `$minViews` filter active.
    let (_, omitted_data) = execute(&schema, query, json!({ "id": "post-rust" }));
    assert_eq!(
        omitted_data,
        json!({
            "single": { "_id": "post-rust", "title": "Rust Content Lake" },
            "filtered": [{ "_id": "post-rust" }]
        })
    );
}

#[test]
fn query_cost_over_limit_is_rejected() {
    let schema = blog_schema();

    let deep_query = "{ allPost { related { ... on Post { author { name } } } } }";
    let shallow_limits = GraphqlLimits {
        max_depth: 3,
        ..GraphqlLimits::DEFAULT
    };
    let err = compile_named(&schema, deep_query, None, json!({}), &shallow_limits)
        .expect_err("depth 4 > limit 3");
    assert!(
        matches!(err, CompileError::DepthExceeded { depth: 4, max: 3 }),
        "{err:?}"
    );

    let alias_query = "{ a: allAuthor { _id } b: allAuthor { _id } c: allAuthor { _id } }";
    let alias_limits = GraphqlLimits {
        max_aliases: 2,
        ..GraphqlLimits::DEFAULT
    };
    let err = compile_named(&schema, alias_query, None, json!({}), &alias_limits)
        .expect_err("3 aliases > limit 2");
    assert!(
        matches!(err, CompileError::TooManyAliases { aliases: 3, max: 2 }),
        "{err:?}"
    );

    let selection_limits = GraphqlLimits {
        max_selections: 2,
        ..GraphqlLimits::DEFAULT
    };
    let err = compile_named(
        &schema,
        "{ allAuthor { _id name email } }",
        None,
        json!({}),
        &selection_limits,
    )
    .expect_err("4 selections > limit 2");
    assert!(
        matches!(
            err,
            CompileError::TooManySelections {
                selections,
                max: 2
            } if selections > 2
        ),
        "{err:?}"
    );

    let tiny_query = GraphqlLimits {
        max_query_bytes: 5,
        ..GraphqlLimits::DEFAULT
    };
    let err = OperationDocument::parse(&schema, "{ allAuthor { _id } }", &tiny_query)
        .expect_err("query bytes over limit");
    assert!(
        matches!(err, CompileError::QueryTooLarge { max: 5, .. }),
        "{err:?}"
    );
}

#[test]
fn directives_skip_and_include() {
    let schema = blog_schema();
    let query = r#"
        query ($showAuthor: Boolean!, $hideViews: Boolean!) {
            Post(id: "post-rust") {
                _id
                title @include(if: true)
                views @skip(if: $hideViews)
                rating @include(if: false)
                ... on Post @include(if: $showAuthor) {
                    author { name }
                }
            }
        }
    "#;
    let (_, data) = execute(
        &schema,
        query,
        json!({ "showAuthor": false, "hideViews": true }),
    );
    assert_eq!(
        data,
        json!({ "Post": { "_id": "post-rust", "title": "Rust Content Lake" } })
    );

    let (_, data_full) = execute(
        &schema,
        query,
        json!({ "showAuthor": true, "hideViews": false }),
    );
    assert_eq!(
        data_full,
        json!({
            "Post": {
                "_id": "post-rust",
                "title": "Rust Content Lake",
                "views": 120,
                "author": { "name": "Ada Lovelace" }
            }
        })
    );

    // Every root field skipped → zero GROQ execution, empty data object.
    let (skipped, empty) = execute(&schema, "{ allPost @skip(if: true) { _id } }", json!({}));
    assert!(skipped.groq().is_none(), "no GROQ when all roots skipped");
    assert_eq!(empty, json!({}));
}

#[test]
fn introspection_schema_and_type() {
    let schema = blog_schema();
    let (compiled, data) = execute(
        &schema,
        r#"{
            __typename
            __schema { queryType { name } }
            postType: __type(name: "Post") { kind name fields { name } }
        }"#,
        json!({}),
    );
    assert!(
        compiled.groq().is_none(),
        "pure introspection executes no GROQ query"
    );
    assert_eq!(data["__typename"], json!("Query"));
    assert_eq!(data["__schema"]["queryType"]["name"], json!("Query"));
    assert_eq!(data["postType"]["kind"], json!("OBJECT"));
    assert_eq!(data["postType"]["name"], json!("Post"));

    // Mixed introspection + concrete query: one GROQ query, merged in response order.
    let (mixed, mixed_data) = execute(
        &schema,
        r#"{
            __typename
            author: Author(id: "author-ada") { name }
            postType: __type(name: "Post") { name }
        }"#,
        json!({}),
    );
    assert!(mixed.groq().is_some(), "mixed query runs one GROQ query");
    assert_eq!(
        mixed_data,
        json!({
            "__typename": "Query",
            "author": { "name": "Ada Lovelace" },
            "postType": { "name": "Post" }
        })
    );
    let keys: Vec<&str> = mixed_data
        .as_object()
        .expect("object")
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(keys, ["__typename", "author", "postType"]);
}

#[test]
fn multi_operation_selection_and_validation() {
    let schema = blog_schema();
    let multi = r"
        query First { allAuthor(where: { active: { eq: true } }) { _id } }
        query Second { allAuthor(where: { active: { eq: false } }) { _id } }
    ";
    let amb = compile_named(&schema, multi, None, json!({}), &GraphqlLimits::DEFAULT).unwrap_err();
    assert!(matches!(amb, CompileError::OperationRequired), "{amb:?}");

    let missing = compile_named(
        &schema,
        multi,
        Some("Third"),
        json!({}),
        &GraphqlLimits::DEFAULT,
    )
    .unwrap_err();
    assert!(matches!(missing, CompileError::OperationNotFound { ref name } if name == "Third"));

    let first = compile_named(
        &schema,
        multi,
        Some("First"),
        json!({}),
        &GraphqlLimits::DEFAULT,
    )
    .expect("named operation compiles");
    let first_data =
        crate::compile_support::eval_compiled(&first, &crate::compile_support::sample_source());
    assert_eq!(first_data["allAuthor"], json!([{ "_id": "author-ada" }]));

    let bad = OperationDocument::parse(&schema, "{ allPost { nope } }", &GraphqlLimits::DEFAULT)
        .unwrap_err();
    assert!(matches!(
        bad,
        CompileError::Syntax { .. } | CompileError::Validation { .. }
    ));

    let missing_var = compile_named(
        &schema,
        "query ($id: ID!) { Post(id: $id) { _id } }",
        None,
        json!({}),
        &GraphqlLimits::DEFAULT,
    )
    .unwrap_err();
    assert!(matches!(missing_var, CompileError::InvalidVariables { .. }));
}

#[test]
fn list_coercion_field_merging_and_shape_guard() {
    let schema = blog_schema();
    let (merged, data) = execute(
        &schema,
        r#"{
            Post(id: "post-rust") { author { _id } ... on Post { author { name } } }
            allPost(where: { _id: { in: "post-rust" } }, sort: { title: ASC }) { _id }
        }"#,
        json!({}),
    );
    assert_eq!(
        data,
        json!({
            "Post": { "author": { "_id": "author-ada", "name": "Ada Lovelace" } },
            "allPost": [{ "_id": "post-rust" }]
        })
    );
    let err = merged.shape_result(json!("unexpected")).unwrap_err();
    assert!(matches!(err, CompileError::InvalidResultShape { .. }));
}
