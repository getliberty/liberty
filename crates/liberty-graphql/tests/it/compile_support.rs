//! Shared blog schema, sample dataset, and end-to-end GROQ execution helpers
//! for the MG2 GraphQL → GROQ compiler integration tests.

use liberty_core::GraphqlLimits;
use liberty_graphql::{
    ApiSpec, CompileError, CompiledQuery, ExecutableSchema, OperationDocument, Variables, compile,
};
use liberty_groq::{DateTime, EvalContext, MemorySource, Value as GroqValue, evaluate, parse};
use serde_json::{Value, json};

use crate::schema::BLOG;

pub(crate) fn blog_schema() -> ExecutableSchema {
    let spec = ApiSpec::parse(BLOG, &GraphqlLimits::DEFAULT).expect("blog spec parses");
    ExecutableSchema::build(&spec).expect("blog schema builds")
}

pub(crate) fn sample_source() -> MemorySource {
    let docs = vec![
        json!({
            "_id": "author-ada",
            "_type": "author",
            "_createdAt": "2024-01-01T00:00:00Z",
            "_updatedAt": "2024-01-02T00:00:00Z",
            "_rev": "rev-a1",
            "name": "Ada Lovelace",
            "email": "ada@example.com",
            "born": "1815-12-10",
            "active": true
        }),
        json!({
            "_id": "author-grace",
            "_type": "author",
            "_createdAt": "2024-01-03T00:00:00Z",
            "_updatedAt": "2024-01-04T00:00:00Z",
            "_rev": "rev-a2",
            "name": "Grace Hopper",
            "email": "grace@example.com",
            "born": "1906-12-09",
            "active": false
        }),
        json!({
            "_id": "post-rust",
            "_type": "blog.post",
            "_createdAt": "2024-02-01T10:00:00Z",
            "_updatedAt": "2024-02-02T10:00:00Z",
            "_rev": "rev-p1",
            "title": "Rust Content Lake",
            "views": 120,
            "rating": 4.8,
            "publishedAt": "2024-02-10T10:00:00Z",
            "link": "https://example.com/rust",
            "summary": "Fast Rust engine",
            "seo": { "_type": "seo", "title": "SEO Rust", "weight": 2.5 },
            "author": { "_type": "reference", "_ref": "author-ada" },
            "tags": ["rust", "groq"],
            "related": [
                { "_type": "reference", "_ref": "author-grace" },
                { "_type": "reference", "_ref": "post-graphql" }
            ],
            "mentions": [
                { "_type": "reference", "_ref": "author-ada" },
                { "_type": "seo", "title": "Inline Mention", "weight": 9.5 },
                { "_type": "reference", "_ref": "author-missing" }
            ],
            "body": [
                { "_type": "block", "_key": "b1", "children": [{ "_type": "span", "text": "Hello" }] }
            ]
        }),
        json!({
            "_id": "post-graphql",
            "_type": "blog.post",
            "_createdAt": "2024-03-01T10:00:00Z",
            "_updatedAt": "2024-03-02T10:00:00Z",
            "_rev": "rev-p2",
            "title": "GraphQL Over GROQ",
            "views": 45,
            "rating": 4.2,
            "publishedAt": "2024-03-15T12:00:00+02:00",
            "seo": { "_type": "seo", "title": "SEO GraphQL", "weight": 1.0 },
            "author": { "_type": "reference", "_ref": "author-grace" },
            "tags": ["graphql"],
            "related": [
                { "_type": "reference", "_ref": "post-missing" }
            ]
        }),
        json!({
            "_id": "drafts.post-wip",
            "_type": "blog.post",
            "_createdAt": "2024-04-01T00:00:00Z",
            "_updatedAt": "2024-04-01T00:00:00Z",
            "_rev": "rev-p3",
            "title": "Draft Idea",
            "views": 5,
            "rating": 3.0,
            "publishedAt": "2024-04-20T08:00:00Z",
            "seo": { "_type": "seo", "title": "SEO Draft", "weight": 0.5 },
            "author": { "_type": "reference", "_ref": "author-ada" }
        }),
    ];
    let groq_docs: Vec<GroqValue> = docs.into_iter().map(GroqValue::from).collect();
    MemorySource::new(groq_docs)
}

pub(crate) fn compile_query(
    schema: &ExecutableSchema,
    query: &str,
    vars: Value,
) -> Result<CompiledQuery, CompileError> {
    compile_named(schema, query, None, vars, &GraphqlLimits::DEFAULT)
}

pub(crate) fn compile_named(
    schema: &ExecutableSchema,
    query: &str,
    op_name: Option<&str>,
    vars: Value,
    limits: &GraphqlLimits,
) -> Result<CompiledQuery, CompileError> {
    let doc = OperationDocument::parse(schema, query, limits)?;
    let variables: Variables = match vars {
        Value::Object(map) => map,
        other => panic!("variables must be a JSON object, got {other}"),
    };
    compile(schema, &doc, op_name, &variables, limits)
}

/// Compiles `query`, parses and evaluates its GROQ (if any) over `sample_source()`,
/// and returns both the compiled query and the shaped GraphQL `data` JSON.
pub(crate) fn execute(
    schema: &ExecutableSchema,
    query: &str,
    vars: Value,
) -> (CompiledQuery, Value) {
    let compiled = compile_query(schema, query, vars).expect("query compiles");
    let data = eval_compiled(&compiled, &sample_source());
    (compiled, data)
}

pub(crate) fn eval_compiled(compiled: &CompiledQuery, source: &MemorySource) -> Value {
    let raw = match compiled.groq() {
        Some(groq) => {
            let parsed = parse(groq).unwrap_or_else(|err| {
                panic!("compiled GROQ failed to parse:\n{groq}\nerror: {err}")
            });
            let mut cx = EvalContext::new(DateTime::EPOCH);
            cx.params = compiled.groq_params();
            evaluate(&parsed, source, &cx)
                .unwrap_or_else(|err| {
                    panic!(
                        "compiled GROQ failed to evaluate:\n{groq}\nparams: {:?}\nerror: {err}",
                        compiled.params()
                    )
                })
                .to_json()
        }
        None => Value::Null,
    };
    compiled.shape_result(raw).expect("result shapes cleanly")
}
