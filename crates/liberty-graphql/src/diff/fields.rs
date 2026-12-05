//! Field changes of objects and interfaces (graphql-js `findFieldChanges`)
//! and of input objects (`findInputObjectTypeChanges`).

use apollo_compiler::Name;
use apollo_compiler::ast::{FieldDefinition, InputValueDefinition};
use apollo_compiler::collections::IndexMap;
use apollo_compiler::schema::Component;

use super::change::{BreakingChangeType as Breaking, DangerousChangeType as Dangerous};
use super::matched::matched;
use super::{SchemaChanges, args, compat};

/// Removed fields, then per kept field its argument changes and whether
/// its type changed unsafely for a reader.
pub(super) fn field_changes(
    type_name: &str,
    old: &IndexMap<Name, Component<FieldDefinition>>,
    new: &IndexMap<Name, Component<FieldDefinition>>,
    out: &mut SchemaChanges,
) {
    let fields = matched(old.values(), new.values(), |f| f.name.as_str());
    for field in fields.removed {
        let description = format!("{type_name}.{} was removed.", field.name);
        out.breaking(Breaking::FieldRemoved, description);
    }
    for (old_field, new_field) in fields.persisted {
        args::arg_changes(type_name, old_field, new_field, out);
        if !compat::safe_for_output(&old_field.ty, &new_field.ty) {
            let description = format!(
                "{type_name}.{} changed type from {} to {}.",
                old_field.name, old_field.ty, new_field.ty
            );
            out.breaking(Breaking::FieldChangedKind, description);
        }
    }
}

/// Added fields (required or optional), removed fields, then kept fields
/// whose type changed unsafely for a writer.
pub(super) fn input_field_changes(
    type_name: &str,
    old: &IndexMap<Name, Component<InputValueDefinition>>,
    new: &IndexMap<Name, Component<InputValueDefinition>>,
    out: &mut SchemaChanges,
) {
    let fields = matched(old.values(), new.values(), |f| f.name.as_str());
    for field in fields.added {
        if field.is_required() {
            let description = format!(
                "A required field {} on input type {type_name} was added.",
                field.name
            );
            out.breaking(Breaking::RequiredInputFieldAdded, description);
        } else {
            let description = format!(
                "An optional field {} on input type {type_name} was added.",
                field.name
            );
            out.dangerous(Dangerous::OptionalInputFieldAdded, description);
        }
    }
    for field in fields.removed {
        let description = format!("{type_name}.{} was removed.", field.name);
        out.breaking(Breaking::FieldRemoved, description);
    }
    for (old_field, new_field) in fields.persisted {
        if !compat::safe_for_input(&old_field.ty, &new_field.ty) {
            let description = format!(
                "{type_name}.{} changed type from {} to {}.",
                old_field.name, old_field.ty, new_field.ty
            );
            out.breaking(Breaking::FieldChangedKind, description);
        }
    }
}
