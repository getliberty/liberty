//! Specification → GraphQL type system AST, built directly from the model
//! (no SDL text round trip, so no escaping): `Query` from `queries`,
//! objects and interfaces, unions, enums, input objects, and a `scalar`
//! definition for each custom scalar referenced. apollo-compiler then
//! validates the whole schema. Cost: O(types + fields + args).

use apollo_compiler::ast::{
    Argument, Definition, Directive, DirectiveList, Document, EnumTypeDefinition,
    EnumValueDefinition, FieldDefinition, InputObjectTypeDefinition, InputValueDefinition,
    InterfaceTypeDefinition, ObjectTypeDefinition, ScalarTypeDefinition, UnionTypeDefinition,
    Value,
};
use apollo_compiler::{Name, Node};

use super::type_refs::{TypeNames, name};
use crate::error::SpecError;
use crate::spec::model::{ArgDef, EnumDef, FieldDef, ObjectDef, QueryDef, SpecModel, TypeDef};

/// The root query type's name.
const QUERY: &str = "Query";

/// The AST of the schema the specification describes.
pub(super) fn document(spec: &SpecModel) -> Result<Document, SpecError> {
    let mut builder = Builder {
        names: TypeNames::new(spec),
    };
    let mut definitions = Vec::with_capacity(spec.types.len() + spec.interfaces.len() + 1);
    definitions.push(builder.query(&spec.queries)?);
    for iface in &spec.interfaces {
        definitions.push(builder.interface(iface)?);
    }
    for def in &spec.types {
        if let Some(definition) = builder.type_def(def)? {
            definitions.push(definition);
        }
    }
    definitions.extend(builder.names.custom_scalars.iter().map(|scalar| {
        Definition::ScalarTypeDefinition(Node::new(ScalarTypeDefinition {
            description: None,
            name: Name::new_unchecked(scalar),
            directives: DirectiveList::default(),
        }))
    }));
    let mut document = Document::new();
    document.definitions = definitions;
    Ok(document)
}

struct Builder<'s> {
    names: TypeNames<'s>,
}

impl Builder<'_> {
    fn query(&mut self, queries: &[QueryDef]) -> Result<Definition, SpecError> {
        let fields = queries.iter().map(|q| {
            let path = format!("{QUERY}.{}", q.field_name);
            let arguments = q
                .args
                .iter()
                .map(|a| self.argument(a, &path))
                .collect::<Result<_, _>>()?;
            Ok(Node::new(FieldDefinition {
                description: None,
                name: name(&q.field_name, &path)?,
                arguments,
                ty: self.names.type_ref(&q.ty, None, &path)?,
                directives: deprecated(q.deprecation_reason.as_deref()),
            }))
        });
        Ok(Definition::ObjectTypeDefinition(Node::new(
            ObjectTypeDefinition {
                description: None,
                name: Name::new_unchecked(QUERY),
                implements_interfaces: Vec::new(),
                directives: DirectiveList::default(),
                fields: fields.collect::<Result<_, SpecError>>()?,
            },
        )))
    }

    fn argument(
        &mut self,
        arg: &ArgDef,
        path: &str,
    ) -> Result<Node<InputValueDefinition>, SpecError> {
        let path = format!("{path}({})", arg.name);
        Ok(Node::new(InputValueDefinition {
            description: arg.description.as_deref().map(Node::new_str),
            name: name(&arg.name, &path)?,
            ty: Node::new(self.names.type_ref(&arg.ty, arg.is_nullable, &path)?),
            default_value: None,
            directives: DirectiveList::default(),
        }))
    }

    /// One `types` entry; `None` for a named list type (no GraphQL type).
    fn type_def(&mut self, def: &TypeDef) -> Result<Option<Definition>, SpecError> {
        Ok(Some(match def {
            TypeDef::Object(object) => {
                Definition::ObjectTypeDefinition(Node::new(ObjectTypeDefinition {
                    description: object.description.as_deref().map(Node::new_str),
                    name: name(&object.name, &object.name)?,
                    implements_interfaces: self.interface_names(object)?,
                    directives: DirectiveList::default(),
                    fields: self.fields(object)?,
                }))
            }
            TypeDef::Interface(iface) => self.interface(iface)?,
            TypeDef::Union(union) => {
                Definition::UnionTypeDefinition(Node::new(UnionTypeDefinition {
                    description: None,
                    name: name(&union.name, &union.name)?,
                    directives: DirectiveList::default(),
                    members: union
                        .types
                        .iter()
                        .map(|m| self.names.named(m, &union.name))
                        .collect::<Result<_, _>>()?,
                }))
            }
            TypeDef::Enum(def) => enumeration(def)?,
            TypeDef::InputObject(input) => {
                Definition::InputObjectTypeDefinition(Node::new(InputObjectTypeDefinition {
                    description: None,
                    name: name(&input.name, &input.name)?,
                    directives: DirectiveList::default(),
                    fields: input
                        .fields
                        .iter()
                        .map(|f| self.input_field(f, &input.name))
                        .collect::<Result<_, _>>()?,
                }))
            }
            TypeDef::List(_) => return Ok(None),
        }))
    }

    fn interface(&mut self, iface: &ObjectDef) -> Result<Definition, SpecError> {
        Ok(Definition::InterfaceTypeDefinition(Node::new(
            InterfaceTypeDefinition {
                description: iface.description.as_deref().map(Node::new_str),
                name: name(&iface.name, &iface.name)?,
                implements_interfaces: self.interface_names(iface)?,
                directives: DirectiveList::default(),
                fields: self.fields(iface)?,
            },
        )))
    }

    fn interface_names(&mut self, object: &ObjectDef) -> Result<Vec<Name>, SpecError> {
        object
            .interfaces
            .iter()
            .map(|i| self.names.named(i, &object.name))
            .collect()
    }

    fn fields(&mut self, object: &ObjectDef) -> Result<Vec<Node<FieldDefinition>>, SpecError> {
        object
            .fields
            .iter()
            .map(|field| {
                let path = format!("{}.{}", object.name, field.field_name);
                Ok(Node::new(FieldDefinition {
                    description: field.description.as_deref().map(Node::new_str),
                    name: name(&field.field_name, &path)?,
                    arguments: Vec::new(),
                    ty: self.names.field_type(field, &path)?,
                    directives: deprecated(field.deprecation_reason.as_deref()),
                }))
            })
            .collect()
    }

    fn input_field(
        &mut self,
        field: &FieldDef,
        parent: &str,
    ) -> Result<Node<InputValueDefinition>, SpecError> {
        let path = format!("{parent}.{}", field.field_name);
        Ok(Node::new(InputValueDefinition {
            description: field.description.as_deref().map(Node::new_str),
            name: name(&field.field_name, &path)?,
            ty: Node::new(self.names.field_type(field, &path)?),
            default_value: None,
            directives: DirectiveList::default(),
        }))
    }
}

fn enumeration(def: &EnumDef) -> Result<Definition, SpecError> {
    let values = def.values.iter().map(|v| {
        Ok(Node::new(EnumValueDefinition {
            description: v.description.as_deref().map(Node::new_str),
            value: name(&v.name, &format!("{}.{}", def.name, v.name))?,
            directives: DirectiveList::default(),
        }))
    });
    Ok(Definition::EnumTypeDefinition(Node::new(
        EnumTypeDefinition {
            description: None,
            name: name(&def.name, &def.name)?,
            directives: DirectiveList::default(),
            values: values.collect::<Result<_, SpecError>>()?,
        },
    )))
}

/// `@deprecated(reason:)` for a `deprecationReason`.
fn deprecated(reason: Option<&str>) -> DirectiveList {
    let Some(reason) = reason else {
        return DirectiveList::default();
    };
    DirectiveList(vec![Node::new(Directive {
        name: Name::new_unchecked("deprecated"),
        arguments: vec![Node::new(Argument {
            name: Name::new_unchecked("reason"),
            value: Node::new(Value::String(reason.to_owned())),
        })],
    })])
}
