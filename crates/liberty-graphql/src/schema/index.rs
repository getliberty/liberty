//! The compile facts of a schema, built once per specification so the
//! compiler (MG2) never reads the specification again: per output field
//! its source attribute and how to read it, per input field its source
//! attribute and whether it filters through a reference, per type its
//! `_type` tag, per root query field what it selects. Build: O(types + fields), every
//! lookup a hash probe; the compiler's lookups are O(1) probes by `&str`.

use std::collections::{HashMap, HashSet};

use foldhash::fast::RandomState;
use foldhash::{HashMap as FoldMap, HashSet as FoldSet};

use crate::error::SpecError;
use crate::spec::filter_string::{DocumentFilter, TypeTag};
use crate::spec::model::{
    Comparator, ConstraintValue, FieldDef, FieldKind, ObjectDef, QueryDef, SpecModel, TypeDef,
};

type Map<V> = HashMap<Box<str>, V, RandomState>;
type Set = HashSet<Box<str>, RandomState>;

/// One input object's fields: field name → facts.
pub(crate) type InputFields = Map<InputFacts>;

/// How a field's value is read from the document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ReadKind {
    /// The attribute itself.
    Plain,
    /// A reference, or a list of references, to dereference (`isReference`,
    /// or a union list whose `references` names every member).
    Reference,
    /// A list of a union whose members are partly references, partly inline
    /// objects: dereference an item only when its member is one of these
    /// (GraphQL type names, from the list's `references`).
    MixedUnion { references: Box<[Box<str>]> },
    /// A `<field>Raw` alias: the attribute's raw JSON, never dereferenced.
    RawAlias,
}

/// What the compiler needs to know about one output field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FieldFacts {
    /// The document attribute: `originalName`, else `fieldName`.
    pub source: Box<str>,
    pub read: ReadKind,
    /// The GraphQL type is a list (never for a raw alias, which is `JSON`).
    pub list: bool,
    /// The named type is an interface or union.
    pub abstract_type: bool,
}

/// What the compiler needs to know about one input field (a `where`
/// filter's field). Taken from the input field itself, never inferred from
/// a same-named output field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct InputFacts {
    /// The document attribute: `originalName`, else `fieldName`.
    pub source: Box<str>,
    /// The field filters the referenced document (`isReference`:
    /// `author->…`).
    pub reference: bool,
}

/// What a root `Query` field selects.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RootQuery {
    /// `<Type>(id:)`: `_id` equal to the named argument; the type tags of
    /// the same type's `all<Type>` filter apply too (MG2).
    Single { id_argument: Box<str> },
    /// `all<Type>`: the documents the filter selects.
    All(DocumentFilter),
}

/// The compile facts of one schema.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct SchemaIndex {
    /// Object or interface name → field name → facts.
    pub fields: Map<Map<FieldFacts>>,
    /// Input object name → field name → facts.
    pub input_fields: Map<InputFields>,
    /// Input objects marked `isConstraintFilter: true` in the spec
    /// (`StringFilter`, `IntFilter`, `Sanity_DocumentFilter`, …).
    pub constraint_filters: Set,
    /// Object type name → its `_type` value.
    pub type_tags: Map<TypeTag>,
    /// `Query` field → what it selects.
    pub queries: Map<RootQuery>,
}

impl SchemaIndex {
    pub(crate) fn build(spec: &SpecModel) -> Result<Self, SpecError> {
        let abstract_types: AbstractTypes<'_> = spec
            .types
            .iter()
            .filter_map(|t| match t {
                TypeDef::Interface(def) => Some((def.name.as_str(), None)),
                TypeDef::Union(def) => Some((def.name.as_str(), Some(def.types.as_slice()))),
                _ => None,
            })
            .chain(spec.interfaces.iter().map(|i| (i.name.as_str(), None)))
            .collect();
        let mut index = Self::default();
        for def in &spec.types {
            match def {
                TypeDef::Object(object) => index.add_object(object, &abstract_types, true),
                TypeDef::Interface(iface) => index.add_object(iface, &abstract_types, false),
                TypeDef::InputObject(input) => {
                    let fields = input
                        .fields
                        .iter()
                        .map(|f| (f.field_name.as_str().into(), input_facts(f)));
                    index
                        .input_fields
                        .insert(input.name.as_str().into(), fields.collect());
                    if input.is_constraint_filter {
                        index.constraint_filters.insert(input.name.as_str().into());
                    }
                }
                _ => {}
            }
        }
        for iface in &spec.interfaces {
            index.add_object(iface, &abstract_types, false);
        }
        for query in &spec.queries {
            let root = root_query(query)?;
            index.queries.insert(query.field_name.as_str().into(), root);
        }
        Ok(index)
    }

    /// Adds an object's (or interface's) fields; an object type also gets
    /// its `_type` tag.
    fn add_object(&mut self, object: &ObjectDef, abstract_types: &AbstractTypes<'_>, tagged: bool) {
        let fields = object
            .fields
            .iter()
            .map(|f| (f.field_name.as_str().into(), field_facts(f, abstract_types)))
            .collect();
        self.fields.insert(object.name.as_str().into(), fields);
        if tagged {
            let tag = object.original_name.as_deref().unwrap_or(&object.name);
            self.type_tags
                .insert(object.name.as_str().into(), TypeTag::new(tag));
        }
    }
}

/// Interface and union names; a union maps to its members.
type AbstractTypes<'s> = FoldMap<&'s str, Option<&'s [String]>>;

fn field_facts(field: &FieldDef, abstract_types: &AbstractTypes<'_>) -> FieldFacts {
    let children = field.children.as_ref();
    let list = matches!(field.kind, Some(FieldKind::List)) && !field.is_raw_alias;
    let named = if list {
        children.and_then(|c| c.ty.as_deref())
    } else {
        field.ty.as_deref()
    };
    let members = named.and_then(|n| abstract_types.get(n).copied().flatten());
    let read = if field.is_raw_alias {
        ReadKind::RawAlias
    } else if field.is_reference || children.is_some_and(|c| c.is_reference) {
        ReadKind::Reference
    } else if let Some(references) = children.map(|c| &c.references).filter(|r| !r.is_empty()) {
        let referenced: FoldSet<&str> = references.iter().map(String::as_str).collect();
        if members.is_none_or(|m| m.iter().all(|member| referenced.contains(member.as_str()))) {
            ReadKind::Reference
        } else {
            ReadKind::MixedUnion {
                references: references.iter().map(|r| r.as_str().into()).collect(),
            }
        }
    } else {
        ReadKind::Plain
    };
    FieldFacts {
        source: source(field),
        read,
        list,
        abstract_type: named.is_some_and(|n| abstract_types.contains_key(n)),
    }
}

fn input_facts(field: &FieldDef) -> InputFacts {
    InputFacts {
        source: source(field),
        reference: field.is_reference,
    }
}

/// The document attribute a field reads: `originalName`, else `fieldName`.
fn source(field: &FieldDef) -> Box<str> {
    field
        .original_name
        .as_deref()
        .unwrap_or(&field.field_name)
        .into()
}

fn root_query(query: &QueryDef) -> Result<RootQuery, SpecError> {
    if let Some(filter) = &query.filter {
        return DocumentFilter::parse(filter)
            .map(RootQuery::All)
            .map_err(|problem| SpecError::unsupported_filter(&query.field_name, filter, problem));
    }
    let path = || format!("Query.{}", query.field_name);
    match query.constraints.as_deref() {
        Some([constraint])
            if constraint.comparator == Comparator::Eq && constraint.field == "_id" =>
        {
            let ConstraintValue::ArgumentValue { arg_name } = &constraint.value;
            if !query.args.iter().any(|a| a.name == *arg_name) {
                return Err(SpecError::invalid(
                    path(),
                    format!("constraint argument `{arg_name}` is not an argument"),
                ));
            }
            Ok(RootQuery::Single {
                id_argument: arg_name.as_str().into(),
            })
        }
        _ => Err(SpecError::invalid(
            path(),
            "a query needs a gen3 `filter` or the one constraint `_id eq <argument>`",
        )),
    }
}
