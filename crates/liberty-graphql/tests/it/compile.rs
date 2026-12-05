//! Task `MG2`: GraphQL query → parameterized GROQ compiler integration tests.
//! Every compiled GROQ query is parsed and evaluated end-to-end with `liberty-groq`
//! over an in-memory blog dataset to prove both syntactic and semantic correctness.

use liberty_graphql::CompileError;
use serde_json::json;

use crate::compile_support::{blog_schema, compile_query, execute};

#[test]
fn all_type_uses_the_spec_filter_string() {
    let schema = blog_schema();
    let (compiled, data) = execute(
        &schema,
        "{ allPost(sort: [{ _id: ASC }]) { _id _type title } }",
        json!({}),
    );
    let groq = compiled.groq().expect("data query emits GROQ");
    assert!(
        !groq.contains("blog.post"),
        "spec _type tag must be bound as a parameter: {groq}"
    );
    assert!(compiled.params().values().any(|v| v == &json!("blog.post")));
    assert_eq!(
        data["allPost"],
        json!([
            {"_id": "drafts.post-wip", "_type": "blog.post", "title": "Draft Idea"},
            {"_id": "post-graphql", "_type": "blog.post", "title": "GraphQL Over GROQ"},
            {"_id": "post-rust", "_type": "blog.post", "title": "Rust Content Lake"}
        ])
    );

    let (all_doc, doc_data) = execute(
        &schema,
        "{ allDocument(sort: [{ _id: ASC }]) { _id _type } }",
        json!({}),
    );
    let doc_groq = all_doc.groq().expect("allDocument emits GROQ");
    assert!(doc_groq.contains("_type in $"), "{doc_groq}");
    assert!(!doc_groq.contains("author") && !doc_groq.contains("blog.post"));
    assert_eq!(doc_data["allDocument"].as_array().map(Vec::len), Some(5));
}

#[test]
fn single_uses_spec_constraints() {
    let schema = blog_schema();
    let (compiled, data) = execute(
        &schema,
        r#"{
            found: Post(id: "post-rust") { _id title }
            wrongType: Post(id: "author-ada") { _id title }
            missing: Post(id: "post-404") { _id title }
            anyDoc: Document(id: "author-ada") { _id __typename ... on Author { name } }
        }"#,
        json!({}),
    );
    let groq = compiled.groq().expect("single query emits GROQ");
    assert!(
        !groq.contains("post-rust") && !groq.contains("author-ada"),
        "id arguments must be bound as params: {groq}"
    );
    assert_eq!(
        data,
        json!({
            "found": { "_id": "post-rust", "title": "Rust Content Lake" },
            "wrongType": null,
            "missing": null,
            "anyDoc": { "_id": "author-ada", "__typename": "Author", "name": "Ada Lovelace" }
        })
    );
}

#[test]
fn where_filters_eq_neq_matches_in_not_in_is_defined() {
    let schema = blog_schema();
    let (_, data) = execute(
        &schema,
        r#"{
            byEq: allPost(where: { title: { eq: "Rust Content Lake" } }) { _id }
            byNeq: allAuthor(where: { name: { neq: "Ada Lovelace" } }) { _id }
            byMatch: allPost(where: { title: { matches: "graphql*" } }) { _id }
            byIn: allPost(where: { _id: { in: ["post-rust", "post-graphql"] } }, sort: [{ _id: ASC }]) { _id }
            byNotIn: allPost(where: { _id: { nin: ["post-rust", "drafts.post-wip"] } }) { _id }
            hasSummary: allPost(where: { summary: { is_defined: true } }) { _id }
            noSummary: allPost(where: { summary: { is_defined: false } }, sort: [{ _id: ASC }]) { _id }
            nestedObj: allPost(where: { seo: { title: { eq: "SEO GraphQL" } } }) { _id }
            nestedRef: allPost(where: { author: { name: { eq: "Grace Hopper" } } }) { _id }
        }"#,
        json!({}),
    );
    assert_eq!(data["byEq"], json!([{ "_id": "post-rust" }]));
    assert_eq!(data["byNeq"], json!([{ "_id": "author-grace" }]));
    assert_eq!(data["byMatch"], json!([{ "_id": "post-graphql" }]));
    assert_eq!(
        data["byIn"],
        json!([{ "_id": "post-graphql" }, { "_id": "post-rust" }])
    );
    assert_eq!(data["byNotIn"], json!([{ "_id": "post-graphql" }]));
    assert_eq!(data["hasSummary"], json!([{ "_id": "post-rust" }]));
    assert_eq!(
        data["noSummary"],
        json!([{ "_id": "drafts.post-wip" }, { "_id": "post-graphql" }])
    );
    assert_eq!(data["nestedObj"], json!([{ "_id": "post-graphql" }]));
    assert_eq!(data["nestedRef"], json!([{ "_id": "post-graphql" }]));
}

#[test]
fn where_filters_gt_gte_lt_lte_on_numbers_and_dates() {
    let schema = blog_schema();
    let (_, data) = execute(
        &schema,
        r#"{
            gtViews: allPost(where: { views: { gt: 45 } }) { _id }
            gteLteViews: allPost(where: { views: { gte: 5, lte: 45 } }, sort: [{ views: ASC }]) { _id }
            ltRating: allPost(where: { rating: { lt: 4.5 } }, sort: [{ rating: ASC }]) { _id }
            bornAfter: allAuthor(where: { born: { gt: "1900-01-01" } }) { _id }
            bornOnOrBefore: allAuthor(where: { born: { lte: "1815-12-10" } }) { _id }
            publishedUtcEq: allPost(where: { publishedAt: { eq: "2024-03-15T10:00:00Z" } }) { _id }
            publishedRange: allPost(
                where: { publishedAt: { gte: "2024-02-10T10:00:00Z", lt: "2024-04-01T00:00:00Z" } },
                sort: [{ _id: ASC }]
            ) { _id }
        }"#,
        json!({}),
    );
    assert_eq!(data["gtViews"], json!([{ "_id": "post-rust" }]));
    assert_eq!(
        data["gteLteViews"],
        json!([{ "_id": "drafts.post-wip" }, { "_id": "post-graphql" }])
    );
    assert_eq!(
        data["ltRating"],
        json!([{ "_id": "drafts.post-wip" }, { "_id": "post-graphql" }])
    );
    assert_eq!(data["bornAfter"], json!([{ "_id": "author-grace" }]));
    assert_eq!(data["bornOnOrBefore"], json!([{ "_id": "author-ada" }]));
    assert_eq!(
        data["publishedUtcEq"],
        json!([{ "_id": "post-graphql" }]),
        "DateTime comparisons normalize timezone offsets (+02:00 == Z)"
    );
    assert_eq!(
        data["publishedRange"],
        json!([{ "_id": "post-graphql" }, { "_id": "post-rust" }])
    );
}

#[test]
fn document_filter_references_and_is_draft() {
    let schema = blog_schema();
    let (_, data) = execute(
        &schema,
        r#"{
            refsAda: allPost(where: { _: { references: "author-ada" } }, sort: [{ _id: ASC }]) { _id }
            onlyDrafts: allPost(where: { _: { is_draft: true } }) { _id }
            publishedOnly: allPost(where: { _: { is_draft: false } }, sort: [{ _id: ASC }]) { _id }
        }"#,
        json!({}),
    );
    assert_eq!(
        data["refsAda"],
        json!([{ "_id": "drafts.post-wip" }, { "_id": "post-rust" }])
    );
    assert_eq!(data["onlyDrafts"], json!([{ "_id": "drafts.post-wip" }]));
    assert_eq!(
        data["publishedOnly"],
        json!([{ "_id": "post-graphql" }, { "_id": "post-rust" }])
    );
}

#[test]
fn sort_and_limit_offset() {
    let schema = blog_schema();
    let (_, data) = execute(
        &schema,
        r"{
            byWeight: allPost(sort: [{ seo: { weight: DESC } }, { title: ASC }]) { _id }
            limitOnly: allPost(sort: [{ views: DESC }], limit: 2) { _id }
            offsetOnly: allPost(sort: [{ views: DESC }], offset: 1) { _id }
            both: allPost(sort: [{ views: DESC }], offset: 1, limit: 1) { _id }
            zeroLimit: allPost(sort: [{ views: DESC }], limit: 0) { _id }
        }",
        json!({}),
    );
    assert_eq!(
        data["byWeight"],
        json!([{ "_id": "post-rust" }, { "_id": "post-graphql" }, { "_id": "drafts.post-wip" }])
    );
    assert_eq!(
        data["limitOnly"],
        json!([{ "_id": "post-rust" }, { "_id": "post-graphql" }])
    );
    assert_eq!(
        data["offsetOnly"],
        json!([{ "_id": "post-graphql" }, { "_id": "drafts.post-wip" }])
    );
    assert_eq!(data["both"], json!([{ "_id": "post-graphql" }]));
    assert_eq!(data["zeroLimit"], json!([]));

    let neg_limit = compile_query(&schema, "{ allPost(limit: -1) { _id } }", json!({}))
        .expect_err("negative limit rejected");
    assert!(
        matches!(neg_limit, CompileError::InvalidArgument { ref argument, .. } if argument == "limit")
    );
    let neg_offset = compile_query(&schema, "{ allPost(offset: -3) { _id } }", json!({}))
        .expect_err("negative offset rejected");
    assert!(
        matches!(neg_offset, CompileError::InvalidArgument { ref argument, .. } if argument == "offset")
    );
}

#[test]
fn is_reference_field_is_deref() {
    let schema = blog_schema();
    let (_, data) = execute(
        &schema,
        r#"{
            rust: Post(id: "post-rust") {
                author { _id name }
                related {
                    __typename
                    ... on Author { name }
                    ... on Post { title }
                }
                mentions {
                    __typename
                    ... on Author { name }
                    ... on Seo { title weight }
                }
            }
            broken: Post(id: "post-graphql") {
                related { __typename ... on Post { title } }
            }
        }"#,
        json!({}),
    );
    assert_eq!(
        data["rust"],
        json!({
            "author": { "_id": "author-ada", "name": "Ada Lovelace" },
            "related": [
                { "__typename": "Author", "name": "Grace Hopper" },
                { "__typename": "Post", "title": "GraphQL Over GROQ" }
            ],
            "mentions": [
                { "__typename": "Author", "name": "Ada Lovelace" },
                { "__typename": "Seo", "title": "Inline Mention", "weight": 9.5 },
                null
            ]
        })
    );
    assert_eq!(data["broken"]["related"], json!([null]));
}

#[test]
fn raw_alias_returns_json() {
    let schema = blog_schema();
    let (_, data) = execute(
        &schema,
        r#"{ withBody: Post(id: "post-rust") { title bodyRaw } noBody: Post(id: "post-graphql") { title bodyRaw } }"#,
        json!({}),
    );
    assert_eq!(
        data["withBody"],
        json!({
            "title": "Rust Content Lake",
            "bodyRaw": [{ "_type": "block", "_key": "b1", "children": [{ "_type": "span", "text": "Hello" }] }]
        })
    );
    assert_eq!(
        data["noBody"],
        json!({ "title": "GraphQL Over GROQ", "bodyRaw": null })
    );
}

#[test]
fn document_interface_union() {
    let schema = blog_schema();
    let (_, data) = execute(
        &schema,
        r#"
        fragment Common on Document { _id __typename }
        fragment PostDetails on Post { label: title author { name } }
        query {
            allDocument(where: { _id: { in: ["author-ada", "post-rust"] } }, sort: [{ _id: ASC }]) {
                ...Common ... on Author { label: name } ...PostDetails
            }
        }
        "#,
        json!({}),
    );
    assert_eq!(
        data["allDocument"],
        json!([
            { "_id": "author-ada", "__typename": "Author", "label": "Ada Lovelace" },
            { "_id": "post-rust", "__typename": "Post", "label": "Rust Content Lake", "author": { "name": "Ada Lovelace" } }
        ])
    );
}
