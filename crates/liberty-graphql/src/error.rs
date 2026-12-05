//! The crate's error types: [`SpecError`] (a deploy specification refused),
//! [`CompileError`] (a GraphQL operation refused), and [`Error`], the union
//! of everything the crate can answer.

/// Everything that can go wrong in `liberty-graphql`.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// A deploy specification was refused.
    #[error(transparent)]
    Spec(#[from] SpecError),
    /// A GraphQL operation could not be parsed, validated, compiled or shaped.
    #[error(transparent)]
    Compile(#[from] CompileError),
}

/// `Result` with this crate's [`Error`].
pub type Result<T> = std::result::Result<T, Error>;

/// Why a deploy specification cannot be served. Validate answers each as a
/// `validationError` (its `Display` is the text); deploy refuses it.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SpecError {
    /// The specification is larger than `Limits::graphql.max_spec_bytes`.
    #[error(
        "the GraphQL specification is {bytes} bytes, over the limit of {max}; \
         split the schema into several APIs (tags) or raise `graphql.max_spec_bytes`"
    )]
    TooLarge {
        /// Bytes received.
        bytes: usize,
        /// The limit.
        max: usize,
    },
    /// Not JSON, or JSON that is not a `GeneratedApiSpecification`.
    #[error(
        "the GraphQL specification is not one the Sanity CLI generates \
         (line {line}, column {column}): {problem}"
    )]
    Malformed {
        /// 1-based line of the problem in the text.
        line: usize,
        /// 1-based column of the problem in the text.
        column: usize,
        /// What the parser found.
        problem: String,
    },
    /// A generation other than `gen3` (plan Q19).
    #[error(
        "GraphQL API generation `{found}` is not supported: Liberty serves `gen3` only; \
         set `generation: 'gen3'` in sanity.cli.ts and deploy again"
    )]
    Generation {
        /// The generation the specification names.
        found: String,
    },
    /// A query's GROQ `filter` is not one of the forms the CLI's gen3
    /// generator writes; Liberty never runs foreign GROQ text.
    #[error(
        "query `{query}` has filter `{found}`, which is not one of the gen3 forms \
         (`_type == \"…\"`, `_type in [\"…\", …]`): {problem}; Liberty serves gen3 \
         specifications as the Sanity CLI generates them"
    )]
    UnsupportedFilter {
        /// The query field the filter belongs to.
        query: String,
        /// The filter text as sent, cut to 200 characters.
        found: String,
        /// Why it is not a gen3 form.
        problem: FilterShapeError,
    },
    /// The specification does not describe a valid GraphQL schema.
    #[error("invalid GraphQL specification at `{path}`: {problem}")]
    Invalid {
        /// Where: `Type.field`, `Query.field(arg)` or a type name.
        path: String,
        /// What is wrong there.
        problem: String,
    },
}

/// Why a query's `filter` is not one of the two gen3 forms.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FilterShapeError {
    /// It does not start with `_type == ` or `_type in `.
    #[error("it does not start with `_type == ` or `_type in `")]
    Prefix,
    /// The value after the prefix is not one JSON string (or array of
    /// strings) spanning the rest of the text.
    #[error("the value is not one JSON {expected}: {cause}")]
    Literal {
        /// `string` or `array of strings`.
        expected: &'static str,
        /// The JSON decoder's message, cut to 200 characters.
        cause: String,
    },
}

/// Why a GraphQL operation cannot be compiled or shaped.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CompileError {
    /// The GraphQL query document exceeds `GraphqlLimits::max_query_bytes`.
    #[error(
        "the GraphQL query is {bytes} bytes, over the limit of {max}; \
         shorten the query or raise `graphql.max_query_bytes`"
    )]
    QueryTooLarge {
        /// Bytes received.
        bytes: usize,
        /// The limit.
        max: usize,
    },
    /// GraphQL syntax error (or parser token/recursion limit reached).
    #[error("GraphQL syntax error: {message}")]
    Syntax {
        /// Bounded diagnostic message.
        message: String,
    },
    /// GraphQL validation error against the deployed schema.
    #[error("GraphQL validation failed: {}", problems.join("; "))]
    Validation {
        /// Bounded diagnostic messages.
        problems: Vec<String>,
    },
    /// The named operation does not exist in the document.
    #[error("unknown GraphQL operation `{name}`")]
    OperationNotFound {
        /// Requested operation name.
        name: String,
    },
    /// The document contains multiple operations and no `operationName` was given.
    #[error("multiple GraphQL operations in document; specify `operationName` to select one")]
    OperationRequired,
    /// A non-query operation (mutation or subscription) was sent to a read-only API.
    #[error("GraphQL `{kind}` operations are not supported; Liberty GraphQL APIs are query-only")]
    UnsupportedOperation {
        /// `mutation` or `subscription`.
        kind: String,
    },
    /// GraphQL variable coercion failed (missing required variable or wrong type).
    #[error("invalid GraphQL variables: {message}")]
    InvalidVariables {
        /// Bounded coercion diagnostic.
        message: String,
    },
    /// Selection depth exceeds `GraphqlLimits::max_depth`.
    #[error(
        "GraphQL query depth {depth} exceeds the limit of {max}; \
         reduce nesting or raise `graphql.max_depth`"
    )]
    DepthExceeded {
        /// Measured depth.
        depth: usize,
        /// The limit.
        max: usize,
    },
    /// Alias count exceeds `GraphqlLimits::max_aliases`.
    #[error(
        "GraphQL query uses {aliases} aliases, over the limit of {max}; \
         reduce aliases or raise `graphql.max_aliases`"
    )]
    TooManyAliases {
        /// Measured aliases.
        aliases: usize,
        /// The limit.
        max: usize,
    },
    /// Total expanded field selections exceed `GraphqlLimits::max_selections`.
    #[error(
        "GraphQL query expands to {selections} field selections, over the limit of {max}; \
         request fewer fields or raise `graphql.max_selections`"
    )]
    TooManySelections {
        /// Measured selections.
        selections: usize,
        /// The limit.
        max: usize,
    },
    /// Introspection execution or depth check failed.
    #[error("GraphQL introspection error: {message}")]
    Introspection {
        /// Bounded diagnostic message.
        message: String,
    },
    /// An argument value is invalid for compilation (e.g. negative `limit`/`offset`).
    #[error("invalid argument `{argument}` on `{field}`: {problem}")]
    InvalidArgument {
        /// Root or parent field name.
        field: String,
        /// Argument name.
        argument: String,
        /// Why it was rejected.
        problem: String,
    },
    /// The GROQ result returned for shaping does not match the compiled query shape.
    #[error("unexpected GROQ result shape: {problem}")]
    InvalidResultShape {
        /// What mismatched.
        problem: String,
    },
}

/// The most characters of specification text or diagnostics one error
/// echoes: errors reach HTTP responses and logs, and a specification may
/// be megabytes.
pub(crate) const MAX_ECHO_CHARS: usize = 200;

/// The most apollo-compiler diagnostics one [`SpecError::Invalid`] lists.
const MAX_DIAGNOSTICS: usize = 20;

impl SpecError {
    pub(crate) fn invalid(path: impl Into<String>, problem: impl Into<String>) -> Self {
        Self::Invalid {
            path: bounded(&path.into()),
            problem: bounded(&problem.into()),
        }
    }

    pub(crate) fn unsupported_filter(query: &str, filter: &str, problem: FilterShapeError) -> Self {
        Self::UnsupportedFilter {
            query: bounded(query),
            found: bounded(filter),
            problem,
        }
    }

    /// One `Invalid` listing the first [`MAX_DIAGNOSTICS`] problems, each
    /// bounded, and how many more there were.
    pub(crate) fn invalid_schema(problems: impl ExactSizeIterator<Item = String>) -> Self {
        let total = problems.len();
        let mut text: Vec<String> = problems
            .take(MAX_DIAGNOSTICS)
            .map(|p| bounded(&p))
            .collect();
        if total > MAX_DIAGNOSTICS {
            text.push(format!("and {} more", total - MAX_DIAGNOSTICS));
        }
        Self::Invalid {
            path: "schema".to_owned(),
            problem: text.join("; "),
        }
    }
}

impl CompileError {
    pub(crate) fn validation(problems: impl ExactSizeIterator<Item = String>) -> Self {
        let total = problems.len();
        let mut bounded_list: Vec<String> = problems
            .take(MAX_DIAGNOSTICS)
            .map(|p| bounded(&p))
            .collect();
        if total > MAX_DIAGNOSTICS {
            bounded_list.push(format!("and {} more", total - MAX_DIAGNOSTICS));
        }
        Self::Validation {
            problems: bounded_list,
        }
    }

    pub(crate) fn invalid_arg(
        field: impl Into<String>,
        argument: impl Into<String>,
        problem: impl Into<String>,
    ) -> Self {
        Self::InvalidArgument {
            field: bounded(&field.into()),
            argument: bounded(&argument.into()),
            problem: bounded(&problem.into()),
        }
    }
}

/// `text` cut to [`MAX_ECHO_CHARS`] characters, with `…` when cut.
pub(crate) fn bounded(text: &str) -> String {
    match text.char_indices().nth(MAX_ECHO_CHARS) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_owned(),
    }
}
