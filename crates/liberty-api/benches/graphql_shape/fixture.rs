//! Shared schema, compiled GraphQL query, and synthetic GROQ result rows for
//! benchmarking and allocation-budgeting `graphql/result-json-roundtrip`.

use liberty_core::GraphqlLimits;
use liberty_graphql::{ApiSpec, CompiledQuery, ExecutableSchema, OperationDocument, Variables};
use liberty_groq::Value;
use liberty_wire::manage::graphql::GraphqlResponse;
use serde::Serialize as _;
use serde_json::json;

const SPEC_JSON: &str = r#"{
  "generation": "gen3",
  "interfaces": [
    {
      "kind": "Interface",
      "name": "Document",
      "fields": [
        {"fieldName": "_id", "type": "ID", "isNullable": true},
        {"fieldName": "_type", "type": "String", "isNullable": true}
      ]
    }
  ],
  "queries": [
    {
      "fieldName": "allPost",
      "filter": "_type == \"blog.post\"",
      "type": {"kind": "List", "isNullable": false, "children": {"type": "Post", "isNullable": false}},
      "args": []
    }
  ],
  "types": [
    {
      "kind": "Type",
      "type": "Object",
      "name": "Author",
      "originalName": "author",
      "interfaces": ["Document"],
      "fields": [
        {"fieldName": "_id", "type": "ID", "isNullable": true},
        {"fieldName": "_type", "type": "String", "isNullable": true},
        {"fieldName": "name", "type": "String"},
        {"fieldName": "active", "type": "Boolean"}
      ]
    },
    {
      "kind": "Type",
      "type": "Object",
      "name": "Post",
      "originalName": "blog.post",
      "interfaces": ["Document"],
      "fields": [
        {"fieldName": "_id", "type": "ID", "isNullable": true},
        {"fieldName": "_type", "type": "String", "isNullable": true},
        {"fieldName": "title", "type": "String"},
        {"fieldName": "views", "type": "Int"},
        {"fieldName": "rating", "type": "Float"},
        {"fieldName": "tags", "kind": "List", "children": {"type": "String"}},
        {"fieldName": "author", "type": "Author", "isReference": true}
      ]
    }
  ]
}"#;

const QUERY: &str = "
query BlogFeed {
  allPost {
    _id
    _type
    title
    views
    rating
    tags
    author {
      _id
      name
      active
    }
  }
}
";

pub(crate) fn compile_feed() -> CompiledQuery {
    let limits = GraphqlLimits::DEFAULT;
    let spec = ApiSpec::parse(SPEC_JSON, &limits).expect("valid spec");
    let schema = ExecutableSchema::build(&spec).expect("valid schema");
    let doc = OperationDocument::parse(&schema, QUERY, &limits).expect("valid op");
    liberty_graphql::compile(&schema, &doc, None, &Variables::default(), &limits).expect("compiles")
}

/// Builds a GROQ root object matching `BlogFeed`'s projection for `rows` posts.
pub(crate) fn groq_result(rows: usize) -> Value {
    let posts: Vec<serde_json::Value> = (0..rows)
        .map(|i| {
            json!({
                "_id": format!("post-{i:04}"),
                "_type": "blog.post",
                "title": format!("Post number {i}: zero-copy GraphQL shaping"),
                "views": i * 17 + 3,
                "rating": 4.5,
                "tags": ["rust", "groq", "graphql", "perf"],
                "author": {
                    "_id": format!("author-{}", i % 25),
                    "name": format!("Author {}", i % 25),
                    "active": i % 2 == 0,
                }
            })
        })
        .collect();
    Value::from(json!({ "allPost": posts }))
}

/// Legacy 3-copy path: GROQ Value -> JSON bytes -> `serde_json::Value` ->
/// `CompiledQuery::shape_result` -> JSON bytes.
pub(crate) fn encode_legacy_roundtrip(compiled: &CompiledQuery, value: &Value) -> Vec<u8> {
    let groq_bytes = value
        .to_json_bytes(u64::MAX, None)
        .expect("serialize groq value");
    let json_val: serde_json::Value = serde_json::from_slice(&groq_bytes).expect("parse groq json");
    let shaped = compiled.shape_result(json_val).expect("shape json result");
    let envelope = GraphqlResponse::data(shaped);
    let mut out = Vec::new();
    let mut ser = serde_json::Serializer::with_formatter(&mut out, liberty_value::JsFormatter);
    envelope.serialize(&mut ser).expect("serialize envelope");
    out
}

/// Direct path (`graphql/result-json-roundtrip`): shape and serialize straight
/// from `&liberty_groq::Value` into JSON bytes in one pass.
pub(crate) fn encode_direct(compiled: &CompiledQuery, value: &Value) -> Vec<u8> {
    let shaped = compiled
        .shape_groq_response(Some(value))
        .expect("shape groq response");
    let mut out = Vec::new();
    let mut ser = serde_json::Serializer::with_formatter(&mut out, liberty_value::JsFormatter);
    shaped.serialize(&mut ser).expect("serialize shaped");
    out
}
