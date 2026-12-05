//! The one table of scalar names: the names the CLI writes into a
//! specification, and the GraphQL scalar each becomes. Clients see these
//! names through introspection and `__typename`, and codegen tools build
//! on them, so every row must match Sanity's server. The rows beyond the
//! five GraphQL built-ins are unverified: settle with fixture
//! `graphql-introspection-gen3`.
//!
//! Sources: `extractFromSanitySchema.ts` (`mapFieldType`, the document
//! fields' `Datetime`), `gen3/generateTypeFilters.ts` (`typeAliases`:
//! `Email`, `Text`, `Url` filter as `String`), `gen3/generateTypeSortings.ts`
//! (`builtInTypes`, which lists `Integer`).

/// How a scalar of the specification appears in the GraphQL schema.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Scalar {
    /// The GraphQL type name.
    pub graphql: &'static str,
    /// A GraphQL built-in (`Int`, `Float`, `String`, `Boolean`, `ID`); the
    /// others are declared with a `scalar` definition when referenced.
    pub built_in: bool,
}

const fn built_in(graphql: &'static str) -> Scalar {
    Scalar {
        graphql,
        built_in: true,
    }
}

const fn custom(graphql: &'static str) -> Scalar {
    Scalar {
        graphql,
        built_in: false,
    }
}

/// Specification name → GraphQL scalar.
const SCALARS: &[(&str, Scalar)] = &[
    ("Boolean", built_in("Boolean")),
    ("Float", built_in("Float")),
    ("ID", built_in("ID")),
    ("Int", built_in("Int")),
    ("Integer", built_in("Int")),
    ("String", built_in("String")),
    ("Email", built_in("String")),
    ("Text", built_in("String")),
    ("Url", built_in("String")),
    ("Date", custom("Date")),
    ("Datetime", custom("DateTime")),
    ("JSON", custom("JSON")),
];

/// The scalar a specification type name denotes, if it is one.
pub(crate) fn scalar(spec_name: &str) -> Option<Scalar> {
    SCALARS
        .iter()
        .find_map(|(name, scalar)| (*name == spec_name).then_some(*scalar))
}

/// The specification name of the JSON scalar (`<field>Raw` aliases).
pub(crate) const JSON: &str = "JSON";

#[cfg(test)]
mod tests {
    use super::scalar;

    #[test]
    fn scalar_names_follow_the_one_table() {
        let graphql = |name| scalar(name).map(|s| s.graphql);
        assert_eq!(graphql("Integer"), Some("Int"));
        assert_eq!(graphql("Int"), Some("Int"));
        for alias in ["Email", "Text", "Url", "String"] {
            assert_eq!(graphql(alias), Some("String"), "{alias}");
        }
        assert_eq!(graphql("Datetime"), Some("DateTime"));
        assert_eq!(graphql("Date"), Some("Date"));
        assert_eq!(graphql("JSON"), Some("JSON"));
        assert_eq!(graphql("Post"), None, "object types are not scalars");
        assert!(!scalar("Datetime").expect("row").built_in);
        assert!(scalar("Email").expect("row").built_in);
    }
}
