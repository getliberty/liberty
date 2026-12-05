//! Which type changes a client cannot notice (graphql-js
//! `isChangeSafeForObjectOrInterfaceField` and
//! `isChangeSafeForInputObjectFieldOrFieldArg`). graphql-js nests
//! `NonNull(List(…))`; apollo-compiler folds non-null into the variant, so
//! each type is first seen as a [`Shape`]: non-null or not, around a list
//! or a name. Cost: O(list depth).

use apollo_compiler::Name;
use apollo_compiler::ast::Type;

/// One layer of a type: whether it is non-null, and what it wraps.
#[derive(Clone, Copy)]
struct Shape<'t> {
    non_null: bool,
    inner: Inner<'t>,
}

#[derive(Clone, Copy)]
enum Inner<'t> {
    List(&'t Type),
    Named(&'t Name),
}

impl<'t> Shape<'t> {
    fn of(ty: &'t Type) -> Self {
        let (non_null, inner) = match ty {
            Type::Named(name) => (false, Inner::Named(name)),
            Type::NonNullNamed(name) => (true, Inner::Named(name)),
            Type::List(item) => (false, Inner::List(item)),
            Type::NonNullList(item) => (true, Inner::List(item)),
        };
        Self { non_null, inner }
    }

    /// The type without its outer non-null.
    fn nullable(self) -> Self {
        Self {
            non_null: false,
            ..self
        }
    }
}

/// A field a client reads may become non-null, never nullable, and must
/// keep its list depth and named type.
pub(super) fn safe_for_output(old: &Type, new: &Type) -> bool {
    output(Shape::of(old), Shape::of(new))
}

fn output(old: Shape<'_>, new: Shape<'_>) -> bool {
    if old.non_null {
        return new.non_null && output(old.nullable(), new.nullable());
    }
    if new.non_null {
        return output(old, new.nullable());
    }
    same_inner(old.inner, new.inner, safe_for_output)
}

/// An argument or input field a client writes may become nullable, never
/// non-null, and must keep its list depth and named type.
pub(super) fn safe_for_input(old: &Type, new: &Type) -> bool {
    input(Shape::of(old), Shape::of(new))
}

fn input(old: Shape<'_>, new: Shape<'_>) -> bool {
    if old.non_null {
        return input(old.nullable(), new.nullable());
    }
    !new.non_null && same_inner(old.inner, new.inner, safe_for_input)
}

/// Both lists with items `items` accepts, or the same name.
fn same_inner(old: Inner<'_>, new: Inner<'_>, items: fn(&Type, &Type) -> bool) -> bool {
    match (old, new) {
        (Inner::List(old), Inner::List(new)) => items(old, new),
        (Inner::Named(old), Inner::Named(new)) => old == new,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use apollo_compiler::ast::Type;
    use apollo_compiler::{name, ty};
    use proptest::prelude::*;

    use super::{safe_for_input, safe_for_output};

    /// Types over two names, up to three list layers, each layer maybe
    /// non-null.
    fn any_type() -> impl Strategy<Value = Type> {
        let named = (any::<bool>(), any::<bool>()).prop_map(|(int, non_null)| {
            let name = if int { name!("Int") } else { name!("String") };
            if non_null {
                Type::NonNullNamed(name)
            } else {
                Type::Named(name)
            }
        });
        named.prop_recursive(3, 8, 1, |item| {
            (item, any::<bool>()).prop_map(|(item, non_null)| {
                if non_null {
                    Type::NonNullList(Box::new(item))
                } else {
                    Type::List(Box::new(item))
                }
            })
        })
    }

    proptest! {
        /// A change a reader cannot notice is one a writer cannot notice
        /// backwards: graphql-js's two rules are each other's mirror.
        #[test]
        fn output_safety_is_input_safety_reversed(old in any_type(), new in any_type()) {
            prop_assert_eq!(safe_for_output(&old, &new), safe_for_input(&new, &old));
        }
    }

    #[test]
    fn output_rules_match_graphql_js() {
        assert!(safe_for_output(&ty!(String), &ty!(String!)));
        assert!(safe_for_output(&ty!([String]), &ty!([String!]!)));
        assert!(!safe_for_output(&ty!(String!), &ty!(String)));
        assert!(!safe_for_output(&ty!([String!]), &ty!([String])));
        assert!(!safe_for_output(&ty!(String), &ty!([String])));
        assert!(!safe_for_output(&ty!(String), &ty!(Int)));
    }

    #[test]
    fn input_rules_match_graphql_js() {
        assert!(safe_for_input(&ty!(String!), &ty!(String)));
        assert!(safe_for_input(&ty!([String!]!), &ty!([String])));
        assert!(!safe_for_input(&ty!(String), &ty!(String!)));
        assert!(!safe_for_input(&ty!([String]), &ty!([String!])));
        assert!(!safe_for_input(&ty!([String]), &ty!(String)));
        assert!(!safe_for_input(&ty!(Int), &ty!(String)));
    }
}
