//! Adversarial audit regression tests for `MG2`: `DoS` budgets (fragment chains,
//! fragment DAGs, deep `where`/`sort` variables, exponential abstract expansion,
//! cyclic introspection), unambiguous abstract shaping without `__typename`,
//! mixed-union unmatched refs, 0-implementer interface single queries, `DateTime`
//! guards, null filters, variable list coercion, and GROQ-keyword aliases.

use std::fmt::Write as _;

use liberty_core::GraphqlLimits;
use liberty_graphql::{ApiSpec, CompileError, ExecutableSchema, OperationDocument};
use liberty_groq::{MemorySource, Value as GroqValue};
use serde_json::{Value, json};

use crate::compile_support::{blog_schema, compile_named, eval_compiled, execute};
use crate::schema::BLOG;

#[test]
fn dos_fragment_chain_and_dag_rejected() {
    let schema = blog_schema();

    let chain = r"
        fragment F1 on Post { ...F2 }
        fragment F2 on Post { ...F3 }
        fragment F3 on Post { ...F4 }
        fragment F4 on Post { _id }
        query { allPost { ...F1 } }
    ";
    let limits = GraphqlLimits {
        max_depth: 3,
        ..GraphqlLimits::DEFAULT
    };
    let err = compile_named(&schema, chain, None, json!({}), &limits).unwrap_err();
    assert!(
        matches!(err, CompileError::DepthExceeded { max: 3, .. }),
        "{err:?}"
    );

    // 10-level binary fragment DAG = 2^10 spreads, rejected in O(max_selections).
    let mut dag = String::from("query { allPost { ...F0 } }\n");
    for i in 0..10 {
        writeln!(
            dag,
            "fragment F{i} on Post {{ ...F{} ...F{} }}",
            i + 1,
            i + 1
        )
        .expect("write fragment");
    }
    dag.push_str("fragment F10 on Post { _id }\n");
    let dag_limits = GraphqlLimits {
        max_selections: 64,
        ..GraphqlLimits::DEFAULT
    };
    let err = compile_named(&schema, &dag, None, json!({}), &dag_limits).unwrap_err();
    assert!(
        matches!(err, CompileError::TooManySelections { max: 64, .. }),
        "{err:?}"
    );
}

#[test]
fn dos_deep_variables_sort_abstract_and_introspection_rejected() {
    let schema = blog_schema();

    // Deeply nested variable JSON rejected before coercion.
    let mut deep = json!({ "eq": "x" });
    for _ in 0..20 {
        deep = json!({ "nested": deep });
    }
    let err = compile_named(
        &schema,
        "query ($w: PostFilter) { allPost(where: $w) { _id } }",
        None,
        json!({ "w": deep }),
        &GraphqlLimits::DEFAULT,
    )
    .unwrap_err();
    assert!(matches!(err, CompileError::DepthExceeded { .. }), "{err:?}");

    // Oversized sort list rejected against max_selections.
    let many_sorts: Vec<Value> = (0..10).map(|_| json!({ "title": "ASC" })).collect();
    let tight = GraphqlLimits {
        max_selections: 6,
        ..GraphqlLimits::DEFAULT
    };
    let err = compile_named(
        &schema,
        "query ($s: [PostSorting!]) { allPost(sort: $s) { _id } }",
        None,
        json!({ "s": many_sorts }),
        &tight,
    )
    .unwrap_err();
    assert!(
        matches!(err, CompileError::TooManySelections { .. }),
        "{err:?}"
    );

    // Exponential abstract projection emission rejected against max_selections.
    let abstract_boom = r"{
        allDocument {
            _id
            ... on Post {
                related { ... on Post { related { ... on Post { related { ... on Author { name } } } } } }
            }
        }
    }";
    let emit_limits = GraphqlLimits {
        max_selections: 12,
        ..GraphqlLimits::DEFAULT
    };
    let err = compile_named(&schema, abstract_boom, None, json!({}), &emit_limits).unwrap_err();
    assert!(
        matches!(err, CompileError::TooManySelections { max: 12, .. }),
        "{err:?}"
    );

    // Cyclic introspection rejected by apollo-compiler's check_max_depth.
    let cyclic = r"{
        __schema {
            types { fields { type { fields { type { fields { type { fields { name } } } } } } } }
        }
    }";
    let wide = GraphqlLimits {
        max_depth: 32,
        ..GraphqlLimits::DEFAULT
    };
    let err = compile_named(&schema, cyclic, None, json!({}), &wide).unwrap_err();
    assert!(matches!(err, CompileError::Introspection { .. }), "{err:?}");
}

#[test]
fn abstract_shaping_without_typename_and_mixed_union_unmatched_ref() {
    let schema = blog_schema();

    // No `__typename` requested; two members share alias `label` and have distinct member fields
    // (including missing `summary` on `post-graphql` which must shape to `null` only on `Post`).
    let (_, data) = execute(
        &schema,
        r#"{
            allDocument(where: { _id: { in: ["author-ada", "post-graphql"] } }, sort: [{ _id: ASC }]) {
                ... on Author { label: name email }
                ... on Post { label: title summary seo { title } }
            }
            aliased: allDocument(where: { _id: { eq: "post-rust" } }) {
                kind: __typename
                ... on Post { title }
            }
            unselected: allDocument(where: { _id: { eq: "post-rust" } }) {
                ... on Author { name }
            }
        }"#,
        json!({}),
    );
    assert_eq!(
        data["allDocument"],
        json!([
            { "label": "Ada Lovelace", "email": "ada@example.com" },
            { "label": "GraphQL Over GROQ", "summary": null, "seo": { "title": "SEO GraphQL" } }
        ])
    );
    assert_eq!(
        data["aliased"],
        json!([{ "kind": "Post", "title": "Rust Content Lake" }])
    );
    assert_eq!(data["unselected"], json!([{}]));

    // MixedUnion `mentions` (references: ["Author"], inline: Seo): a stray ref to a Post doc
    // must evaluate to `null` (never `{}`).
    let source = MemorySource::new(vec![
        GroqValue::from(json!({ "_id": "p-target", "_type": "blog.post", "title": "Other" })),
        GroqValue::from(json!({ "_id": "a1", "_type": "author", "name": "Ada" })),
        GroqValue::from(json!({
            "_id": "p1",
            "_type": "blog.post",
            "mentions": [
                { "_type": "reference", "_ref": "a1" },
                { "_type": "reference", "_ref": "p-target" },
                { "_type": "seo", "title": "Meta", "weight": 1.5 }
            ]
        })),
    ]);
    let compiled = compile_named(
        &schema,
        r#"{ Post(id: "p1") { mentions { ... on Author { name } ... on Seo { title } } } }"#,
        None,
        json!({}),
        &GraphqlLimits::DEFAULT,
    )
    .expect("compiles");
    let shaped = eval_compiled(&compiled, &source);
    assert_eq!(
        shaped["Post"]["mentions"],
        json!([{ "name": "Ada" }, null, { "title": "Meta" }])
    );
}

#[test]
fn single_interface_with_zero_implementers_matches_nothing() {
    let mut model: Value = serde_json::from_str(BLOG).expect("valid JSON");
    model["interfaces"]
        .as_array_mut()
        .expect("interfaces")
        .push(json!({
            "kind": "Interface",
            "name": "EmptyDoc",
            "fields": [{ "fieldName": "_id", "type": "ID", "isNullable": true }]
        }));
    model["queries"]
        .as_array_mut()
        .expect("queries")
        .push(json!({
            "fieldName": "EmptyDoc",
            "type": "EmptyDoc",
            "args": [{ "name": "id", "type": "ID", "isNullable": false }],
            "constraints": [{ "comparator": "eq", "field": "_id", "value": { "kind": "argumentValue", "argName": "id" } }]
        }));
    let text = serde_json::to_string(&model).expect("serializes");
    let spec = ApiSpec::parse(&text, &GraphqlLimits::DEFAULT).expect("parses");
    let schema = ExecutableSchema::build(&spec).expect("builds");

    let (compiled, data) = execute(
        &schema,
        r#"{ EmptyDoc(id: "post-rust") { _id } }"#,
        json!({}),
    );
    let groq = compiled.groq().expect("emits GROQ");
    assert!(
        groq.contains("_type in $"),
        "must guard empty interface with `_type in []`: {groq}"
    );
    assert_eq!(data["EmptyDoc"], Value::Null);
}

#[test]
fn null_filters_datetime_guard_coercion_mutations_and_keyword_aliases() {
    let schema = blog_schema();

    // Mutation & subscription are rejected cleanly.
    let mut_err = OperationDocument::parse(
        &schema,
        "mutation { allPost { _id } }",
        &GraphqlLimits::DEFAULT,
    )
    .unwrap_err();
    assert!(matches!(
        mut_err,
        CompileError::Syntax { .. } | CompileError::Validation { .. }
    ));

    // eq: null, neq: null, invalid DateTime guard, offset >= count, variable list coercion,
    // and GROQ reserved keywords used as GraphQL aliases.
    let (_, data) = execute(
        &schema,
        r#"
        query ($dir: SortOrder, $singleId: [ID!]) {
            missingSummary: allPost(where: { summary: { eq: null } }, sort: [{ _id: ASC }]) { _id }
            presentSummary: allPost(where: { summary: { neq: null } }) { _id }
            badDate: allPost(where: { publishedAt: { eq: "not-a-datetime" } }) { _id }
            pastEnd: allPost(offset: 99) { _id }
            varSort: allPost(sort: { views: $dir }, limit: 1) { _id }
            varListCoerce: allPost(where: { _id: { in: $singleId } }) { _id }
            kw: Post(id: "post-rust") {
                in: _id
                match: title
                true: views
                null: rating
                asc: summary
                desc: link
                select: _type
                order: _rev
            }
        }
        "#,
        json!({ "dir": "DESC", "singleId": "post-graphql" }),
    );
    assert_eq!(
        data["missingSummary"],
        json!([{ "_id": "drafts.post-wip" }, { "_id": "post-graphql" }])
    );
    assert_eq!(data["presentSummary"], json!([{ "_id": "post-rust" }]));
    assert_eq!(data["badDate"], json!([]));
    assert_eq!(data["pastEnd"], json!([]));
    assert_eq!(data["varSort"], json!([{ "_id": "post-rust" }]));
    assert_eq!(data["varListCoerce"], json!([{ "_id": "post-graphql" }]));
    assert_eq!(
        data["kw"],
        json!({
            "in": "post-rust",
            "match": "Rust Content Lake",
            "true": 120,
            "null": 4.8,
            "asc": "Fast Rust engine",
            "desc": "https://example.com/rust",
            "select": "blog.post",
            "order": "rev-p1"
        })
    );
}
