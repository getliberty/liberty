//! Root `Query` field compilation: assembles all concrete root fields into one
//! parameterized GROQ object expression and builds the [`RootPlan`].

use apollo_compiler::ast::Type;
use apollo_compiler::executable::{Field, Selection};
use apollo_compiler::response::JsonMap as ApolloJsonMap;
use apollo_compiler::{ExecutableDocument, Node};
use liberty_core::GraphqlLimits;
use serde_json::{Map, Value};

use super::clause::{compile_all_filter, compile_single_filter, compile_slice, compile_sort};
use liberty_groq::write_string_literal;

use super::params::ParamBag;
use super::projection::{CollectedFields, CompileCtx, compile_projection};
use super::shape::{RootPlan, ShapeNode};
use super::values::{arg_named_type, resolve_field_arg, resolve_int_arg};
use crate::error::CompileError;
use crate::schema::{ExecutableSchema, RootQuery};
use crate::spec::filter_string::DocumentFilter;

pub(super) fn is_introspection_field(name: &str) -> bool {
    matches!(name, "__schema" | "__type" | "__typename")
}

/// Builds the single GROQ query (if any concrete root fields exist), bound
/// parameters, and [`RootPlan`] for `root_fields`.
pub(super) fn build_root_query(
    schema: &ExecutableSchema,
    document: &ExecutableDocument,
    root_fields: &CollectedFields<'_>,
    coerced: &ApolloJsonMap,
    limits: &GraphqlLimits,
    introspection: &mut Map<String, Value>,
) -> Result<(Option<String>, ParamBag, RootPlan), CompileError> {
    let mut params = ParamBag::default();
    let mut root_plan = RootPlan::new();
    let mut groq_entries = Vec::new();
    {
        let mut ctx = CompileCtx::new(document, schema, coerced, &mut params, limits);
        for (response_key, fields) in root_fields {
            let name = fields[0].name.as_str();
            if is_introspection_field(name) {
                let value = introspection
                    .remove(response_key.as_str())
                    .unwrap_or(Value::Null);
                root_plan.push_introspection(response_key.as_str().to_owned(), value);
                continue;
            }
            let (expr, shape) = compile_root_field(&mut ctx, fields)?;
            let mut entry = String::with_capacity(response_key.len() + expr.len() + 4);
            write_string_literal(&mut entry, response_key.as_str());
            entry.push_str(": ");
            entry.push_str(&expr);
            groq_entries.push(entry);
            root_plan.push_concrete(response_key.as_str().to_owned(), shape);
        }
    }
    let groq = (!groq_entries.is_empty()).then(|| format!("{{ {} }}", groq_entries.join(", ")));
    Ok((groq, params, root_plan))
}

fn compile_root_field(
    ctx: &mut CompileCtx<'_>,
    fields: &[&Node<Field>],
) -> Result<(String, ShapeNode), CompileError> {
    let primary = fields[0];
    let field_name = primary.name.as_str();
    let root_query = ctx.schema.index().queries.get(field_name).ok_or_else(|| {
        CompileError::InvalidResultShape {
            problem: format!("missing root query metadata for `Query.{field_name}`"),
        }
    })?;
    let merged: Vec<Selection> = fields
        .iter()
        .flat_map(|f| f.selection_set.selections.iter().cloned())
        .collect();
    let return_type = primary.ty().inner_named_type().as_str();
    let (projection, item_shape) = compile_projection(ctx, &merged, return_type)?;
    match root_query {
        RootQuery::Single { id_argument } => {
            let id_val =
                resolve_field_arg(primary, id_argument, ctx.schema, ctx.variables, ctx.limits)?
                    .ok_or_else(|| {
                        CompileError::invalid_arg(
                            field_name,
                            id_argument.as_ref(),
                            "missing required identifier argument",
                        )
                    })?;
            let predicate = compile_single_filter(id_val, return_type, ctx.schema, ctx.params);
            Ok((format!("*[{predicate}][0]{projection}"), item_shape))
        }
        RootQuery::All(doc_filter) => {
            compile_all_root(ctx, primary, doc_filter, &projection, item_shape)
        }
    }
}

fn compile_all_root(
    ctx: &mut CompileCtx<'_>,
    primary: &Field,
    doc_filter: &DocumentFilter,
    projection: &str,
    item_shape: ShapeNode,
) -> Result<(String, ShapeNode), CompileError> {
    let field_name = primary.name.as_str();
    let where_arg = resolve_field_arg(primary, "where", ctx.schema, ctx.variables, ctx.limits)?;
    let predicate = compile_all_filter(
        doc_filter,
        where_arg.as_ref(),
        arg_named_type(primary, "where"),
        ctx.schema,
        ctx.params,
        ctx.limits,
        field_name,
    )?;
    let sort_arg = resolve_field_arg(primary, "sort", ctx.schema, ctx.variables, ctx.limits)?;
    let order = compile_sort(
        sort_arg.as_ref(),
        arg_named_type(primary, "sort"),
        ctx.schema,
        ctx.limits,
        field_name,
    )?;
    let offset = resolve_int_arg(primary, "offset", ctx.schema, ctx.variables, ctx.limits)?;
    let limit = resolve_int_arg(primary, "limit", ctx.schema, ctx.variables, ctx.limits)?;
    let slice = compile_slice(offset, limit, ctx.params, field_name)?;
    let mut groq = format!("*[{predicate}]");
    if let Some(o) = order {
        groq.push_str(&o);
    }
    if let Some(s) = slice {
        groq.push_str(&s);
    }
    groq.push_str(projection);
    let non_null = matches!(primary.ty(), Type::NonNullList(_) | Type::NonNullNamed(_));
    Ok((
        groq,
        ShapeNode::List {
            non_null,
            item: Box::new(item_shape),
        },
    ))
}
