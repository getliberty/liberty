//! The serde model of the CLI's `GeneratedApiSpecification`
//! (`@sanity/cli` `actions/graphql/types.ts`, written by `gen3/*.ts`).
//!
//! Fields the CLI adds as metadata (`crossDatasetReferenceMetadata`,
//! `references`, `inlineObjects`, a union's `interfaces`, a sorted
//! snapshot's empty `fields`) are not modelled: they do not change the
//! GraphQL schema, and the stored text keeps them. A `kind` the model does
//! not know is refused (`Malformed`), never skipped.

use serde::Deserialize;

/// The whole specification.
#[derive(Debug, Deserialize)]
pub(crate) struct SpecModel {
    pub generation: String,
    pub interfaces: Vec<ObjectDef>,
    pub queries: Vec<QueryDef>,
    pub types: Vec<TypeDef>,
}

/// One entry of `types` (or `interfaces`, which are `Interface` objects).
#[derive(Debug, Deserialize)]
#[serde(tag = "kind")]
pub(crate) enum TypeDef {
    /// `ConvertedType` with `kind: "Type"`: an object type.
    #[serde(rename = "Type")]
    Object(ObjectDef),
    /// `ConvertedType` with `kind: "Interface"`.
    Interface(ObjectDef),
    /// `ConvertedUnion`.
    Union(UnionDef),
    /// `ConvertedEnum` (`SortOrder`).
    Enum(EnumDef),
    /// `InputObjectType`: filters and sorting inputs.
    InputObject(InputDef),
    /// A named array type of the Sanity schema (`getArrayDefinition` with a
    /// top-level name). GraphQL has no named list types and no field refers
    /// to it by name (array fields carry their `children` inline), so it
    /// adds nothing to the schema.
    List(serde::de::IgnoredAny),
}

/// An object type or interface.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ObjectDef {
    pub name: String,
    #[serde(default)]
    pub fields: Vec<FieldDef>,
    pub description: Option<String>,
    #[serde(default)]
    pub interfaces: Vec<String>,
    /// The Sanity type name (`_type` value), when it differs from `name`.
    pub original_name: Option<String>,
}

/// A field of an object, interface or input object.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct FieldDef {
    pub field_name: String,
    #[serde(rename = "type")]
    pub ty: Option<String>,
    pub kind: Option<FieldKind>,
    pub children: Option<ListChildren>,
    pub is_nullable: Option<bool>,
    #[serde(default)]
    pub is_reference: bool,
    #[serde(default)]
    pub is_raw_alias: bool,
    /// The Sanity attribute name, when it differs from `fieldName`.
    pub original_name: Option<String>,
    pub description: Option<String>,
    pub deprecation_reason: Option<String>,
}

/// The only field `kind` the generator writes.
#[derive(Debug, Clone, Copy, Deserialize)]
pub(crate) enum FieldKind {
    List,
}

/// The item type of a list field or list type reference.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ListChildren {
    #[serde(rename = "type")]
    pub ty: Option<String>,
    pub is_nullable: Option<bool>,
    #[serde(default)]
    pub is_reference: bool,
    /// For a union of references and inline objects: the members that are
    /// references.
    #[serde(default)]
    pub references: Vec<String>,
}

/// `ConvertedUnion`.
#[derive(Debug, Deserialize)]
pub(crate) struct UnionDef {
    pub name: String,
    pub types: Vec<String>,
}

/// `ConvertedEnum`.
#[derive(Debug, Deserialize)]
pub(crate) struct EnumDef {
    pub name: String,
    pub values: Vec<EnumValueDef>,
}

/// One enum value; its numeric `value` is the CLI's own bookkeeping.
#[derive(Debug, Deserialize)]
pub(crate) struct EnumValueDef {
    pub name: String,
    pub description: Option<String>,
}

/// `InputObjectType`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct InputDef {
    pub name: String,
    pub fields: Vec<FieldDef>,
    #[serde(default)]
    pub is_constraint_filter: bool,
}

/// `QueryDefinition`: one field of `Query`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct QueryDef {
    pub field_name: String,
    #[serde(rename = "type")]
    pub ty: TypeRef,
    pub args: Vec<ArgDef>,
    pub constraints: Option<Vec<ConstraintDef>>,
    /// GROQ text; parsed into a typed filter, never run as text.
    pub filter: Option<String>,
    pub deprecation_reason: Option<String>,
}

/// A query argument.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ArgDef {
    pub name: String,
    #[serde(rename = "type")]
    pub ty: TypeRef,
    pub is_nullable: Option<bool>,
    pub description: Option<String>,
}

/// A type reference of a query or argument: a name, or a `ListDefinition`.
#[derive(Debug, Deserialize)]
#[serde(untagged)]
pub(crate) enum TypeRef {
    Named(String),
    List(ListDef),
}

/// `ListDefinition`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ListDef {
    pub children: ListChildren,
    pub is_nullable: Option<bool>,
}

/// One `constraints` entry of a single-document query.
#[derive(Debug, Deserialize)]
pub(crate) struct ConstraintDef {
    pub comparator: Comparator,
    pub field: String,
    pub value: ConstraintValue,
}

/// The comparators gen3 writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Comparator {
    Eq,
}

/// A constraint's value: always a query argument in gen3.
#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub(crate) enum ConstraintValue {
    #[serde(rename_all = "camelCase")]
    ArgumentValue { arg_name: String },
}
