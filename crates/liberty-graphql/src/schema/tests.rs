//! The schema and facts built from the blog fixture (a gen3 specification
//! in the CLI's shapes): queries, types, facts, introspection.

use apollo_compiler::introspection::{check_max_depth, partial_execute};
use apollo_compiler::request::coerce_variable_values;
use apollo_compiler::response::JsonMap;
use apollo_compiler::schema::ExtendedType;
use apollo_compiler::validation::Valid;
use apollo_compiler::{ExecutableDocument, Schema};
use liberty_core::GraphqlLimits;
use serde_json::json;

use super::executable::validated_schema;
use super::index::{FieldFacts, InputFacts, ReadKind, RootQuery, SchemaIndex};
use crate::spec::ApiSpec;
use crate::spec::filter_string::{DocumentFilter, TypeTag};

const BLOG: &str = include_str!("../../tests/specs/blog.json");

fn blog() -> ApiSpec {
    ApiSpec::parse(BLOG, &GraphqlLimits::DEFAULT).expect("parses")
}

fn blog_schema() -> Valid<Schema> {
    validated_schema(&blog().model).expect("builds")
}

fn blog_index() -> SchemaIndex {
    SchemaIndex::build(&blog().model).expect("indexes")
}

/// The type of `Type.field` as GraphQL prints it.
fn field_type(schema: &Schema, ty: &str, field: &str) -> String {
    let def = schema.type_field(ty, field).expect("field exists");
    def.ty.to_string()
}

#[test]
fn schema_from_spec_has_all_and_single_queries() {
    let schema = blog_schema();
    assert_eq!(field_type(&schema, "Query", "Post"), "Post");
    assert_eq!(field_type(&schema, "Query", "allPost"), "[Post!]!");
    assert_eq!(field_type(&schema, "Query", "allDocument"), "[Document!]!");
    let all_post = schema.type_field("Query", "allPost").expect("allPost");
    let args: Vec<String> = all_post
        .arguments
        .iter()
        .map(|a| format!("{}: {}", a.name, a.ty))
        .collect();
    assert_eq!(
        args,
        [
            "where: PostFilter",
            "sort: [PostSorting!]",
            "limit: Int",
            "offset: Int"
        ]
    );
    let single = schema.type_field("Query", "Post").expect("Post");
    assert_eq!(single.arguments[0].ty.to_string(), "ID!");
    assert!(
        single.directives.get("deprecated").is_some(),
        "deprecationReason → @deprecated"
    );

    let queries = blog_index().queries;
    let tag = TypeTag::new;
    assert_eq!(
        queries["allPost"],
        RootQuery::All(DocumentFilter::Type(tag("blog.post")))
    );
    assert_eq!(
        queries["allDocument"],
        RootQuery::All(DocumentFilter::Types(
            [tag("author"), tag("blog.post")].into()
        ))
    );
    assert_eq!(
        queries["Post"],
        RootQuery::Single {
            id_argument: "id".into()
        }
    );
}

#[test]
fn field_types_follow_the_spec_shapes() {
    let schema = blog_schema();
    assert_eq!(field_type(&schema, "Post", "publishedAt"), "DateTime");
    assert_eq!(field_type(&schema, "Post", "link"), "String");
    assert_eq!(field_type(&schema, "Post", "views"), "Int");
    assert_eq!(field_type(&schema, "Post", "tags"), "[String]");
    assert_eq!(field_type(&schema, "Post", "related"), "[AuthorOrPost]");
    assert_eq!(
        field_type(&schema, "Post", "bodyRaw"),
        "JSON",
        "a raw alias is JSON, not a list"
    );
    assert_eq!(field_type(&schema, "Author", "born"), "Date");
    assert_eq!(field_type(&schema, "Post", "_id"), "ID");
    let string_filter = schema
        .get_input_object("StringFilter")
        .expect("StringFilter");
    assert_eq!(string_filter.fields["in"].ty.to_string(), "[String!]");
    for scalar in ["DateTime", "Date", "JSON"] {
        assert!(schema.types.contains_key(scalar), "{scalar} is declared");
    }
}

#[test]
fn field_facts_cover_every_object_field() {
    let schema = blog_schema();
    let index = blog_index();
    for (name, ty) in &schema.types {
        let fields = match ty {
            ExtendedType::Object(o) if name != "Query" && !ty.is_built_in() => &o.fields,
            ExtendedType::Interface(i) if !ty.is_built_in() => &i.fields,
            _ => continue,
        };
        for field in fields.keys() {
            assert!(
                index.fields[name.as_str()].contains_key(field.as_str()),
                "{name}.{field}"
            );
        }
    }
    let post = &index.fields["Post"];
    let facts = |source: &str, read, list, abstract_type| FieldFacts {
        source: source.into(),
        read,
        list,
        abstract_type,
    };
    assert_eq!(
        post["bodyRaw"],
        facts("body", ReadKind::RawAlias, false, false)
    );
    assert_eq!(
        post["author"],
        facts("author", ReadKind::Reference, false, false)
    );
    assert_eq!(
        post["related"],
        facts("related", ReadKind::Reference, true, true)
    );
    assert_eq!(post["tags"], facts("tags", ReadKind::Plain, true, false));
    let mixed = ReadKind::MixedUnion {
        references: ["Author".into()].into(),
    };
    assert_eq!(
        post["mentions"],
        facts("mentions", mixed, true, true),
        "only Author items deref"
    );
    assert_eq!(index.type_tags["Post"], TypeTag::new("blog.post"));
    assert_eq!(index.type_tags["Seo"], TypeTag::new("seo"));
    assert!(
        !index.type_tags.contains_key("Document"),
        "an interface has no tag"
    );
}

#[test]
fn input_facts_come_from_the_input_fields() {
    let schema = blog_schema();
    let index = blog_index();
    for (name, ty) in &schema.types {
        if let ExtendedType::InputObject(input) = ty {
            for field in input.fields.keys() {
                assert!(
                    index.input_fields[name.as_str()].contains_key(field.as_str()),
                    "{name}.{field}"
                );
            }
        }
    }
    let post = &index.input_fields["PostFilter"];
    let facts = |source: &str, reference| InputFacts {
        source: source.into(),
        reference,
    };
    assert_eq!(
        post["author"],
        facts("author", true),
        "`isReference` of the input field"
    );
    assert_eq!(post["title"], facts("title", false));
}

#[test]
fn introspection_answers_types_of_spec() {
    let schema = blog_schema();
    let query = r#"{
        __schema { queryType { name } }
        post: __type(name: "Post") { kind fields { name type { kind name ofType { name } } } }
        filter: __type(name: "PostFilter") { inputFields { name type { name } } }
        sort: __type(name: "SortOrder") { enumValues { name } }
        __typename
    }"#;
    let document =
        ExecutableDocument::parse_and_validate(&schema, query, "q.graphql").expect("valid query");
    let operation = document.operations.get(None).expect("one operation");
    let variables =
        coerce_variable_values(&schema, operation, &JsonMap::new()).expect("no variables");
    check_max_depth(&document, operation).expect("shallow");
    let response = partial_execute(
        &schema,
        &schema.implementers_map(),
        &document,
        operation,
        &variables,
    )
    .expect("executes");
    assert!(response.errors.is_empty(), "{:?}", response.errors);
    let data = serde_json::to_value(response.data).expect("JSON");
    assert_eq!(data["__schema"]["queryType"]["name"], "Query");
    assert_eq!(data["__typename"], "Query");
    assert_eq!(data["post"]["kind"], "OBJECT");
    let field = |list: &serde_json::Value, name: &str| {
        let items = list.as_array().expect("a list");
        items
            .iter()
            .find(|f| f["name"] == name)
            .expect("present")
            .clone()
    };
    let published = field(&data["post"]["fields"], "publishedAt");
    assert_eq!(
        published["type"],
        json!({"kind": "SCALAR", "name": "DateTime", "ofType": null})
    );
    let author = field(&data["filter"]["inputFields"], "author");
    assert_eq!(author["type"]["name"], "AuthorFilter");
    assert_eq!(
        data["sort"]["enumValues"],
        json!([{"name": "ASC"}, {"name": "DESC"}])
    );
}
