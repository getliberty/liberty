//! GraphQL `CollectFields`: evaluates `@skip`/`@include` directives, expands
//! inline and named fragments for a concrete type, and merges fields sharing
//! a response key.

use std::collections::HashSet;

use apollo_compiler::ast::{DirectiveList, Value as AstValue};
use apollo_compiler::collections::IndexMap;
use apollo_compiler::executable::{Field, Selection};
use apollo_compiler::response::{JsonMap as ApolloJsonMap, JsonValue as ApolloValue};
use apollo_compiler::schema::ExtendedType;
use apollo_compiler::{ExecutableDocument, Name, Node};

use crate::error::CompileError;
use crate::schema::ExecutableSchema;

/// Collected fields in GraphQL response-key order, with duplicate response keys
/// merged into one entry (GraphQL spec `CollectFields`).
pub(in crate::compile) type CollectedFields<'doc> = IndexMap<Name, Vec<&'doc Node<Field>>>;

/// Evaluates `@skip` and `@include` directives on a selection against coerced variables.
pub(super) fn should_include(
    directives: &DirectiveList,
    variables: &ApolloJsonMap,
) -> Result<bool, CompileError> {
    if let Some(skip) = directives.get("skip")
        && eval_directive_bool(skip, variables)?
    {
        return Ok(false);
    }
    if let Some(include) = directives.get("include")
        && !eval_directive_bool(include, variables)?
    {
        return Ok(false);
    }
    Ok(true)
}

fn eval_directive_bool(
    directive: &apollo_compiler::ast::Directive,
    variables: &ApolloJsonMap,
) -> Result<bool, CompileError> {
    let val = directive.specified_argument_by_name("if").ok_or_else(|| {
        CompileError::invalid_arg(
            directive.name.as_str(),
            "if",
            "missing required `if` argument",
        )
    })?;
    match val.as_ref() {
        AstValue::Boolean(b) => Ok(*b),
        AstValue::Variable(var) => variables
            .get(var.as_str())
            .and_then(ApolloValue::as_bool)
            .ok_or_else(|| CompileError::InvalidVariables {
                message: format!(
                    "directive `@{}` variable `${var}` must be a Boolean",
                    directive.name
                ),
            }),
        _ => Err(CompileError::invalid_arg(
            directive.name.as_str(),
            "if",
            "`if` argument must be a Boolean",
        )),
    }
}

struct Collector<'doc, 's> {
    document: &'doc ExecutableDocument,
    concrete_type: &'s str,
    schema: &'s ExecutableSchema,
    variables: &'s ApolloJsonMap,
    visited: HashSet<&'doc str>,
    grouped: CollectedFields<'doc>,
}

/// Collects and merges all fields applicable to `concrete_type` from `selections`.
pub(in crate::compile) fn collect_fields<'doc>(
    document: &'doc ExecutableDocument,
    selections: &'doc [Selection],
    concrete_type: &str,
    schema: &ExecutableSchema,
    variables: &ApolloJsonMap,
) -> Result<CollectedFields<'doc>, CompileError> {
    let mut collector = Collector {
        document,
        concrete_type,
        schema,
        variables,
        visited: HashSet::new(),
        grouped: CollectedFields::default(),
    };
    collector.walk(selections)?;
    Ok(collector.grouped)
}

impl<'doc> Collector<'doc, '_> {
    fn walk(&mut self, selections: &'doc [Selection]) -> Result<(), CompileError> {
        for selection in selections {
            match selection {
                Selection::Field(field) => {
                    if should_include(&field.directives, self.variables)? {
                        self.grouped
                            .entry(field.response_key().clone())
                            .or_default()
                            .push(field);
                    }
                }
                Selection::InlineFragment(inline) => {
                    if !should_include(&inline.directives, self.variables)? {
                        continue;
                    }
                    let matches = inline.type_condition.as_ref().is_none_or(|cond| {
                        type_applies(self.schema, self.concrete_type, cond.as_str())
                    });
                    if matches {
                        self.walk(&inline.selection_set.selections)?;
                    }
                }
                Selection::FragmentSpread(spread) => {
                    if !should_include(&spread.directives, self.variables)?
                        || !self.visited.insert(spread.fragment_name.as_str())
                    {
                        continue;
                    }
                    if let Some(fragment) = spread.fragment_def(self.document)
                        && type_applies(
                            self.schema,
                            self.concrete_type,
                            fragment.selection_set.ty.as_str(),
                        )
                    {
                        self.walk(&fragment.selection_set.selections)?;
                    }
                }
            }
        }
        Ok(())
    }
}

fn type_applies(schema: &ExecutableSchema, concrete_type: &str, condition: &str) -> bool {
    if concrete_type == condition {
        return true;
    }
    if let Some(impls) = schema.implementers().get(condition)
        && impls.objects.iter().any(|o| o.as_str() == concrete_type)
    {
        return true;
    }
    if let Some(union_def) = schema.schema().get_union(condition)
        && union_def
            .members
            .iter()
            .any(|m| m.name.as_str() == concrete_type)
    {
        return true;
    }
    false
}

/// Deterministic sorted list of concrete object type names for `type_name`.
pub(super) fn possible_concrete_types(schema: &ExecutableSchema, type_name: &str) -> Vec<String> {
    match schema.schema().types.get(type_name) {
        Some(ExtendedType::Object(_)) => vec![type_name.to_owned()],
        Some(ExtendedType::Interface(_)) => {
            let mut names: Vec<String> = schema
                .implementers()
                .get(type_name)
                .map_or_default(|imp| imp.objects.iter().map(|n| n.as_str().to_owned()).collect());
            names.sort_unstable();
            names
        }
        Some(ExtendedType::Union(u)) => {
            let mut names: Vec<String> = u
                .members
                .iter()
                .map(|m| m.name.as_str().to_owned())
                .collect();
            names.sort_unstable();
            names
        }
        _ => Vec::new(),
    }
}
