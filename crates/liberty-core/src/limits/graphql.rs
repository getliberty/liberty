//! [`GraphqlLimits`]: what one GraphQL API deploy and one GraphQL request
//! may cost (`liberty-graphql`). Sanity documents no limits here, so
//! these are Liberty's own and admit every specification the Sanity CLI
//! generates for a realistic Studio.

/// Bounds of the GraphQL APIs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct GraphqlLimits {
    /// Bytes of one deploy specification (the `schema` the CLI sends to
    /// validate and deploy). Measured: the largest gen3 specification in
    /// the Sanity CLI's own generator tests (`gen3.test.ts.snap`,
    /// `manySelfRefsSchema`, 43 document types) is 178,071 bytes as
    /// compact JSON, about 4.1 KB per document type; a 250-type Studio is
    /// about 1 MiB, and ×8 headroom gives 8 MiB.
    pub max_spec_bytes: usize,
    /// Bytes of one GraphQL query document accepted for parsing.
    pub max_query_bytes: usize,
    /// Lexer tokens accepted in one GraphQL query document.
    pub max_tokens: usize,
    /// Maximum field selection nesting depth of one GraphQL operation
    /// (standard GraphQL introspection reaches depth 12).
    pub max_depth: usize,
    /// Maximum number of aliased fields in one GraphQL operation after
    /// fragment expansion.
    pub max_aliases: usize,
    /// Maximum total expanded field selections in one GraphQL operation
    /// (bounds fragment-expansion breadth).
    pub max_selections: usize,
}

impl GraphqlLimits {
    /// The defaults (`Limits::DEFAULT.graphql`).
    pub const DEFAULT: Self = Self {
        max_spec_bytes: 8 << 20,
        max_query_bytes: 128 << 10,
        max_tokens: 16_384,
        max_depth: 16,
        max_aliases: 64,
        max_selections: 512,
    };
}
