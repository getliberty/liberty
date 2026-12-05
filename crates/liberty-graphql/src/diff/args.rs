//! Argument changes of one field (graphql-js `findArgChanges`). No
//! argument of a gen3 specification has a default value, so the
//! `ARG_DEFAULT_VALUE_CHANGE` branch has nothing to compare.

use apollo_compiler::ast::FieldDefinition;

use super::change::{BreakingChangeType as Breaking, DangerousChangeType as Dangerous};
use super::matched::matched;
use super::{SchemaChanges, compat};

/// Removed arguments, kept arguments whose type changed unsafely, then
/// added arguments (required or optional).
pub(super) fn arg_changes(
    type_name: &str,
    old: &FieldDefinition,
    new: &FieldDefinition,
    out: &mut SchemaChanges,
) {
    let field = format!("{type_name}.{}", old.name);
    let args = matched(old.arguments.iter(), new.arguments.iter(), |a| {
        a.name.as_str()
    });
    for arg in args.removed {
        let description = format!("{field} arg {} was removed.", arg.name);
        out.breaking(Breaking::ArgRemoved, description);
    }
    for (old_arg, new_arg) in args.persisted {
        if !compat::safe_for_input(&old_arg.ty, &new_arg.ty) {
            let description = format!(
                "{field} arg {} has changed type from {} to {}.",
                old_arg.name, old_arg.ty, new_arg.ty
            );
            out.breaking(Breaking::ArgChangedKind, description);
        }
    }
    for arg in args.added {
        if arg.is_required() {
            let description = format!("A required arg {} on {field} was added.", arg.name);
            out.breaking(Breaking::RequiredArgAdded, description);
        } else {
            let description = format!("An optional arg {} on {field} was added.", arg.name);
            out.dangerous(Dangerous::OptionalArgAdded, description);
        }
    }
}
