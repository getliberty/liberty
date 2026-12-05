//! [`diff`] and the type-level changes (graphql-js `findTypeChanges`,
//! `findEnumTypeChanges`, `findUnionTypeChanges`,
//! `findImplementedInterfacesChanges`).

use apollo_compiler::collections::{IndexMap, IndexSet};
use apollo_compiler::schema::{Component, ComponentName, ExtendedType, FieldDefinition};
use apollo_compiler::{Name, Schema};

use super::change::{BreakingChangeType as Breaking, DangerousChangeType as Dangerous};
use super::matched::matched;
use super::{SchemaChanges, fields};
use crate::schema::ExecutableSchema;

/// The fields of an object or interface type.
type Fields = IndexMap<Name, Component<FieldDefinition>>;

/// The breaking and dangerous changes from `old` to `new`, as graphql-js
/// finds them. Types only `new` has are not changes.
pub fn diff(old: &ExecutableSchema, new: &ExecutableSchema) -> SchemaChanges {
    let mut changes = SchemaChanges::default();
    type_changes(old.schema(), new.schema(), &mut changes);
    changes
}

/// Removed types, then the changes inside each type both schemas have.
fn type_changes(old: &Schema, new: &Schema, out: &mut SchemaChanges) {
    let types = matched(old.types.values(), new.types.values(), |ty| {
        ty.name().as_str()
    });
    for ty in types.removed {
        let description = if ty.is_scalar() && ty.is_built_in() {
            format!(
                "Standard scalar {} was removed because it is not referenced anymore.",
                ty.name()
            )
        } else {
            format!("{} was removed.", ty.name())
        };
        out.breaking(Breaking::TypeRemoved, description);
    }
    for (old_ty, new_ty) in types.persisted {
        persisted_type_changes(old_ty, new_ty, out);
    }
}

fn persisted_type_changes(old: &ExtendedType, new: &ExtendedType, out: &mut SchemaChanges) {
    match (old, new) {
        (ExtendedType::Enum(old), ExtendedType::Enum(new)) => {
            let values = matched(old.values.values(), new.values.values(), |v| {
                v.value.as_str()
            });
            for value in values.added {
                let description = format!("{} was added to enum type {}.", value.value, old.name);
                out.dangerous(Dangerous::ValueAddedToEnum, description);
            }
            for value in values.removed {
                let description =
                    format!("{} was removed from enum type {}.", value.value, old.name);
                out.breaking(Breaking::ValueRemovedFromEnum, description);
            }
        }
        (ExtendedType::Union(old), ExtendedType::Union(new)) => {
            let members = matched(old.members.iter(), new.members.iter(), |m| m.as_str());
            for member in members.added {
                let description = format!("{member} was added to union type {}.", old.name);
                out.dangerous(Dangerous::TypeAddedToUnion, description);
            }
            for member in members.removed {
                let description = format!("{member} was removed from union type {}.", old.name);
                out.breaking(Breaking::TypeRemovedFromUnion, description);
            }
        }
        (ExtendedType::InputObject(old), ExtendedType::InputObject(new)) => {
            fields::input_field_changes(&old.name, &old.fields, &new.fields, out);
        }
        (ExtendedType::Object(old), ExtendedType::Object(new)) => {
            let interfaces = (&old.implements_interfaces, &new.implements_interfaces);
            implementer_changes(&old.name, (&old.fields, &new.fields), interfaces, out);
        }
        (ExtendedType::Interface(old), ExtendedType::Interface(new)) => {
            let interfaces = (&old.implements_interfaces, &new.implements_interfaces);
            implementer_changes(&old.name, (&old.fields, &new.fields), interfaces, out);
        }
        _ if std::mem::discriminant(old) != std::mem::discriminant(new) => {
            let description = format!(
                "{} changed from {} to {}.",
                old.name(),
                kind_name(old),
                kind_name(new)
            );
            out.breaking(Breaking::TypeChangedKind, description);
        }
        _ => {}
    }
}

/// An object or interface type's changes: its `(old, new)` fields, then the
/// `(old, new)` interfaces it implements.
fn implementer_changes(
    type_name: &str,
    (old_fields, new_fields): (&Fields, &Fields),
    (old, new): (&IndexSet<ComponentName>, &IndexSet<ComponentName>),
    out: &mut SchemaChanges,
) {
    fields::field_changes(type_name, old_fields, new_fields, out);
    let interfaces = matched(old.iter(), new.iter(), |i| i.as_str());
    for iface in interfaces.added {
        let description = format!("{iface} added to interfaces implemented by {type_name}.");
        out.dangerous(Dangerous::ImplementedInterfaceAdded, description);
    }
    for iface in interfaces.removed {
        let description = format!("{type_name} no longer implements interface {iface}.");
        out.breaking(Breaking::ImplementedInterfaceRemoved, description);
    }
}

/// graphql-js `typeKindName`.
fn kind_name(ty: &ExtendedType) -> &'static str {
    match ty {
        ExtendedType::Scalar(_) => "a Scalar type",
        ExtendedType::Object(_) => "an Object type",
        ExtendedType::Interface(_) => "an Interface type",
        ExtendedType::Union(_) => "a Union type",
        ExtendedType::Enum(_) => "an Enum type",
        ExtendedType::InputObject(_) => "an Input type",
    }
}
