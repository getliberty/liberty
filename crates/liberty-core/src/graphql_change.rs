//! graphql-js schema diff change types (`BreakingChangeType` and
//! `DangerousChangeType`), shared by `liberty-graphql` (the diff engine),
//! `liberty-wire` (validate responses) and `liberty-manage` (the
//! `graphql.validate` command).

use std::fmt;

use serde::{Deserialize, Serialize};

macro_rules! change_types {
    (
        $(#[$meta:meta])*
        pub enum $name:ident {
            $(
                $(#[$vmeta:meta])*
                $variant:ident => $wire:literal,
            )+
        }
    ) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
        #[serde(rename_all = "SCREAMING_SNAKE_CASE")]
        pub enum $name {
            $(
                $(#[$vmeta])*
                $variant,
            )+
        }

        impl $name {
            /// Every variant in declaration order.
            pub const ALL: &'static [Self] = &[$(Self::$variant),+];

            /// The graphql-js `SCREAMING_SNAKE_CASE` wire name.
            pub const fn name(self) -> &'static str {
                match self {
                    $(Self::$variant => $wire,)+
                }
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(self.name())
            }
        }
    };
}

change_types! {
    /// A change that can break an operation that worked against the old
    /// schema. Only the names the port can emit from a gen3 specification:
    /// the directive changes need custom directives and none of a
    /// specification's arguments has a default value.
    pub enum BreakingChangeType {
        /// A type is gone.
        TypeRemoved => "TYPE_REMOVED",
        /// A type is now another kind (object, enum, input, …).
        TypeChangedKind => "TYPE_CHANGED_KIND",
        /// A union lost a member.
        TypeRemovedFromUnion => "TYPE_REMOVED_FROM_UNION",
        /// An enum lost a value.
        ValueRemovedFromEnum => "VALUE_REMOVED_FROM_ENUM",
        /// An input object gained a non-null field.
        RequiredInputFieldAdded => "REQUIRED_INPUT_FIELD_ADDED",
        /// An object or interface no longer implements an interface.
        ImplementedInterfaceRemoved => "IMPLEMENTED_INTERFACE_REMOVED",
        /// A field of an object, interface or input object is gone.
        FieldRemoved => "FIELD_REMOVED",
        /// A field's type changed in a way a client can notice.
        FieldChangedKind => "FIELD_CHANGED_KIND",
        /// A field gained a non-null argument.
        RequiredArgAdded => "REQUIRED_ARG_ADDED",
        /// A field lost an argument.
        ArgRemoved => "ARG_REMOVED",
        /// An argument's type changed in a way a client can notice.
        ArgChangedKind => "ARG_CHANGED_KIND",
    }
}

change_types! {
    /// A change that can make an existing operation behave differently
    /// without failing it.
    pub enum DangerousChangeType {
        /// An enum gained a value.
        ValueAddedToEnum => "VALUE_ADDED_TO_ENUM",
        /// A union gained a member.
        TypeAddedToUnion => "TYPE_ADDED_TO_UNION",
        /// An input object gained a nullable field (`sanity graphql deploy`
        /// does not count it).
        OptionalInputFieldAdded => "OPTIONAL_INPUT_FIELD_ADDED",
        /// A field gained a nullable argument.
        OptionalArgAdded => "OPTIONAL_ARG_ADDED",
        /// An object or interface implements another interface.
        ImplementedInterfaceAdded => "IMPLEMENTED_INTERFACE_ADDED",
    }
}

#[cfg(test)]
mod tests {
    use super::{BreakingChangeType, DangerousChangeType};

    #[test]
    fn breaking_and_dangerous_change_types_round_trip_exact_graphql_js_names() {
        for &kind in BreakingChangeType::ALL {
            let json = serde_json::to_string(&kind).unwrap();
            assert_eq!(json, format!("\"{}\"", kind.name()));
            assert_eq!(
                serde_json::from_str::<BreakingChangeType>(&json).unwrap(),
                kind
            );
        }
        for &kind in DangerousChangeType::ALL {
            let json = serde_json::to_string(&kind).unwrap();
            assert_eq!(json, format!("\"{}\"", kind.name()));
            assert_eq!(
                serde_json::from_str::<DangerousChangeType>(&json).unwrap(),
                kind
            );
        }
    }
}
