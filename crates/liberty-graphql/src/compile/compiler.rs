//! Entry points for parsing, validating, and compiling GraphQL operations into
//! a single parameterized GROQ query (plus introspection and result shaping).

use std::collections::BTreeMap;

use apollo_compiler::executable::{Operation, OperationType};
use apollo_compiler::introspection::{check_max_depth, partial_execute};
use apollo_compiler::parser::Parser;
use apollo_compiler::request::coerce_variable_values;
use apollo_compiler::response::JsonMap as ApolloJsonMap;
use apollo_compiler::validation::Valid;
use apollo_compiler::{ExecutableDocument, Node};
use liberty_core::GraphqlLimits;
use serde_json::{Map, Value};

use super::cost::check_operation_cost;
use super::projection::{CollectedFields, collect_fields};
use super::root::{build_root_query, is_introspection_field};
use super::shape::RootPlan;
use super::shape_groq::ShapedGroqResponse;
use super::values::{apollo_map_to_serde, serde_map_to_apollo};
use crate::error::{CompileError, bounded};
use crate::schema::ExecutableSchema;

/// GraphQL request variables (`{"id": "...", ...}`).
pub type Variables = Map<String, Value>;

/// A parsed and validated GraphQL executable document, reusable across requests
/// for the same [`ExecutableSchema`] revision.
#[derive(Debug, Clone)]
pub struct OperationDocument {
    document: Valid<ExecutableDocument>,
}

impl OperationDocument {
    /// Parses and validates `query` against `schema` under `limits`.
    pub fn parse(
        schema: &ExecutableSchema,
        query: &str,
        limits: &GraphqlLimits,
    ) -> Result<Self, CompileError> {
        if query.len() > limits.max_query_bytes {
            return Err(CompileError::QueryTooLarge {
                bytes: query.len(),
                max: limits.max_query_bytes,
            });
        }
        let recursion_limit = limits.max_depth.saturating_mul(8).max(64);
        let parsed = Parser::new()
            .token_limit(limits.max_tokens)
            .recursion_limit(recursion_limit)
            .parse_executable(schema.valid_schema(), query, "query.graphql")
            .map_err(|with_errors| {
                let msg = with_errors
                    .errors
                    .iter()
                    .map(|d| d.to_json().message)
                    .next()
                    .unwrap_or_else(|| "syntax error".to_owned());
                CompileError::Syntax {
                    message: bounded(&msg),
                }
            })?;
        let document = parsed
            .validate(schema.valid_schema())
            .map_err(|with_errors| {
                let problems: Vec<String> = with_errors
                    .errors
                    .iter()
                    .map(|d| d.to_json().message)
                    .collect();
                CompileError::validation(problems.into_iter())
            })?;
        Ok(Self { document })
    }
}

/// The compiled form of one GraphQL operation: at most one parameterized GROQ
/// query plus a shaper that turns the GROQ result into GraphQL `data`.
#[derive(Debug, Clone)]
pub struct CompiledQuery {
    groq: Option<String>,
    params: BTreeMap<String, Value>,
    root_plan: RootPlan,
}

impl CompiledQuery {
    /// The compiled GROQ query, or `None` when answered solely by introspection
    /// (or when all root fields were skipped by directives).
    pub fn groq(&self) -> Option<&str> {
        self.groq.as_deref()
    }

    /// The bound GROQ parameters (keyed without `$`).
    pub fn params(&self) -> &BTreeMap<String, Value> {
        &self.params
    }

    /// The bound GROQ parameters as a `serde_json::Map` for `liberty-groq`.
    pub fn groq_params(&self) -> Map<String, Value> {
        self.params
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect()
    }

    /// Shapes the raw GROQ evaluation result into the GraphQL `data` object.
    pub fn shape_result(&self, groq_result: Value) -> Result<Value, CompileError> {
        self.root_plan.shape(groq_result)
    }

    /// Validates `groq_result` against this operation's response shape and
    /// returns a zero-copy [`serde::Serialize`] view of `{"data": ...}` directly
    /// over `&liberty_groq::Value` (`O(values)`, zero intermediate
    /// `serde_json::Value` tree and zero per-key `String` clones).
    pub fn shape_groq_response<'a>(
        &'a self,
        groq_result: Option<&'a liberty_groq::Value>,
    ) -> Result<impl serde::Serialize + 'a, CompileError> {
        ShapedGroqResponse::new(&self.root_plan, groq_result)
    }
}

/// Compiles one operation in `document` against `schema` with `variables`.
///
/// Enforces `limits` (depth, aliases, selection breadth), resolves directives
/// and variables, answers any root introspection fields (`__schema`, `__type`,
/// `__typename`), and compiles all concrete root fields into one parameterized
/// GROQ query (zero N+1).
pub fn compile(
    schema: &ExecutableSchema,
    document: &OperationDocument,
    operation_name: Option<&str>,
    variables: &Variables,
    limits: &GraphqlLimits,
) -> Result<CompiledQuery, CompileError> {
    let operation = select_operation(&document.document, operation_name)?;
    if operation.operation_type != OperationType::Query {
        return Err(CompileError::UnsupportedOperation {
            kind: operation.operation_type.name().to_owned(),
        });
    }
    check_operation_cost(&document.document, operation, limits)?;
    let raw_vars = serde_map_to_apollo(variables, limits)?;
    let coerced =
        coerce_variable_values(schema.valid_schema(), operation, &raw_vars).map_err(|err| {
            CompileError::InvalidVariables {
                message: bounded(&err.message().to_string()),
            }
        })?;
    let root_fields = collect_fields(
        &document.document,
        &operation.selection_set.selections,
        operation.object_type().as_str(),
        schema,
        &coerced,
    )?;
    let mut introspection = run_introspection(schema, document, operation, &coerced, &root_fields)?;
    let (groq, params, root_plan) = build_root_query(
        schema,
        &document.document,
        &root_fields,
        &coerced,
        limits,
        &mut introspection,
    )?;
    Ok(CompiledQuery {
        groq,
        params: params.into_map(),
        root_plan,
    })
}

fn select_operation<'a>(
    document: &'a ExecutableDocument,
    operation_name: Option<&str>,
) -> Result<&'a Node<Operation>, CompileError> {
    if let Some(name) = operation_name {
        return document.operations.named.get(name).ok_or_else(|| {
            CompileError::OperationNotFound {
                name: bounded(name),
            }
        });
    }
    if let Some(anon) = &document.operations.anonymous {
        if document.operations.named.is_empty() {
            return Ok(anon);
        }
        return Err(CompileError::OperationRequired);
    }
    if document.operations.named.len() == 1
        && let Some(op) = document.operations.named.values().next()
    {
        return Ok(op);
    }
    Err(CompileError::OperationRequired)
}

fn run_introspection(
    schema: &ExecutableSchema,
    document: &OperationDocument,
    operation: &Operation,
    coerced: &Valid<ApolloJsonMap>,
    root_fields: &CollectedFields<'_>,
) -> Result<Map<String, Value>, CompileError> {
    let has_schema_meta = root_fields
        .values()
        .any(|f| matches!(f[0].name.as_str(), "__schema" | "__type"));
    let has_any_meta = root_fields
        .values()
        .any(|f| is_introspection_field(f[0].name.as_str()));
    if !has_any_meta {
        return Ok(Map::new());
    }
    if has_schema_meta {
        check_max_depth(&document.document, operation).map_err(|err| {
            CompileError::Introspection {
                message: bounded(&err.message().to_string()),
            }
        })?;
    }
    let response = partial_execute(
        schema.valid_schema(),
        schema.implementers(),
        &document.document,
        operation,
        coerced,
    )
    .map_err(|err| CompileError::Introspection {
        message: bounded(&err.message().to_string()),
    })?;
    if let Some(first_err) = response.errors.first() {
        return Err(CompileError::Introspection {
            message: bounded(&first_err.message),
        });
    }
    Ok(response.data.as_ref().map_or_default(apollo_map_to_serde))
}
