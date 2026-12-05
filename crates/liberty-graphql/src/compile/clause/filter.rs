//! Root document filters (`all<Type>`, `<Type>(id:)`) and recursive GraphQL
//! `where` input compilation into parameterized GROQ filter predicates.
//!
//! Every `_type` tag, ID, scalar value, and array operand is bound via
//! [`ParamBag::bind`] — never spliced into GROQ text. Nesting depth and total
//! predicate count are bounded by [`GraphqlLimits`].

use apollo_compiler::schema::ExtendedType;
use liberty_core::GraphqlLimits;
use serde_json::{Map, Value};

use super::input::{InputArg, InputLevel};
use super::operators::{compile_constraint_filter, compile_document_level_filter, push_predicate};
use crate::compile::params::{ParamBag, append_member_attr};
use crate::error::CompileError;
use crate::schema::ExecutableSchema;
use crate::spec::filter_string::{DocumentFilter, TypeTag};

/// Shared context for recursive `where` compilation.
pub(super) struct FilterCtx<'a> {
    pub(super) schema: &'a ExecutableSchema,
    pub(super) params: &'a mut ParamBag,
    pub(super) limits: &'a GraphqlLimits,
    pub(super) field_name: &'a str,
}

/// Current attribute path during recursive `where` compilation.
#[derive(Debug, Clone, Default)]
pub(super) struct FilterPath {
    expr: String,
    after_deref: bool,
}

impl FilterPath {
    pub(super) fn is_root(&self) -> bool {
        self.expr.is_empty()
    }

    pub(super) fn expr(&self) -> &str {
        &self.expr
    }

    fn push(&self, source: &str, reference: bool) -> Self {
        let mut expr = String::with_capacity(self.expr.len() + source.len() + 4);
        append_member_attr(&mut expr, &self.expr, source, self.after_deref);
        if reference {
            expr.push_str("->");
        }
        Self {
            expr,
            after_deref: reference,
        }
    }

    pub(super) fn leaf(&self, source: &str) -> String {
        let mut expr = String::with_capacity(self.expr.len() + source.len() + 2);
        append_member_attr(&mut expr, &self.expr, source, self.after_deref);
        expr
    }
}

/// Compiles an `all<Type>` filter predicate from its spec [`DocumentFilter`]
/// and optional `where` input object.
pub(in crate::compile) fn compile_all_filter(
    doc_filter: &DocumentFilter,
    where_arg: Option<&Value>,
    where_type: Option<&str>,
    schema: &ExecutableSchema,
    params: &mut ParamBag,
    limits: &GraphqlLimits,
    field_name: &str,
) -> Result<String, CompileError> {
    let mut predicates = Vec::new();
    push_predicate(
        &mut predicates,
        compile_doc_filter(doc_filter, params),
        limits,
    )?;
    match (where_arg, where_type) {
        (None | Some(Value::Null), _) | (_, None) => {}
        (Some(Value::Object(map)), Some(type_name)) => {
            let mut ctx = FilterCtx {
                schema,
                params,
                limits,
                field_name,
            };
            compile_object_filter(
                &mut ctx,
                map,
                type_name,
                &FilterPath::default(),
                0,
                &mut predicates,
            )?;
        }
        (Some(_), Some(_)) => {
            return Err(CompileError::invalid_arg(
                field_name,
                "where",
                "expected filter input object",
            ));
        }
    }
    Ok(join_predicates(&predicates))
}

/// Compiles a `<Type>(id:)` filter predicate: `_id == $id` combined with the
/// `_type` tag(s) of `return_type`. Always emits `_type in $tags` for interfaces
/// and unions even when they have 0 implementers.
pub(in crate::compile) fn compile_single_filter(
    id_value: Value,
    return_type: &str,
    schema: &ExecutableSchema,
    params: &mut ParamBag,
) -> String {
    let id_param = params.bind(id_value);
    let mut predicates = vec![format!("_id == {id_param}")];
    if let Some(tag) = schema.index().type_tags.get(return_type) {
        let p = params.bind(Value::String(tag.as_str().to_owned()));
        predicates.push(format!("_type == {p}"));
    } else if matches!(
        schema.schema().types.get(return_type),
        Some(ExtendedType::Interface(_) | ExtendedType::Union(_))
    ) {
        let mut tags: Vec<&str> = schema
            .implementers()
            .get(return_type)
            .map_or_default(|impls| {
                impls
                    .objects
                    .iter()
                    .filter_map(|obj| {
                        schema
                            .index()
                            .type_tags
                            .get(obj.as_str())
                            .map(TypeTag::as_str)
                    })
                    .collect()
            });
        tags.sort_unstable();
        predicates.push(format!("_type in {}", bind_tags(tags, params)));
    }
    join_predicates(&predicates)
}

fn compile_doc_filter(filter: &DocumentFilter, params: &mut ParamBag) -> String {
    match filter {
        DocumentFilter::Type(tag) => {
            let p = params.bind(Value::String(tag.as_str().to_owned()));
            format!("_type == {p}")
        }
        DocumentFilter::Types(tags) => {
            let p = bind_tags(tags.iter().map(TypeTag::as_str), params);
            format!("_type in {p}")
        }
    }
}

fn bind_tags<'a>(tags: impl IntoIterator<Item = &'a str>, params: &mut ParamBag) -> String {
    let arr = Value::Array(
        tags.into_iter()
            .map(|t| Value::String(t.to_owned()))
            .collect(),
    );
    params.bind(arr)
}

fn compile_object_filter(
    ctx: &mut FilterCtx<'_>,
    map: &Map<String, Value>,
    input_type_name: &str,
    path: &FilterPath,
    depth: usize,
    out: &mut Vec<String>,
) -> Result<(), CompileError> {
    let level = InputLevel::enter(
        ctx.schema,
        ctx.limits,
        ctx.field_name,
        InputArg::Where,
        input_type_name,
        depth,
    )?;
    for (key, value) in map {
        let sub_map = match value {
            Value::Null => continue,
            Value::Object(obj) => obj,
            _ => {
                let msg = format!("expected filter object for `{input_type_name}.{key}`");
                return Err(CompileError::invalid_arg(ctx.field_name, "where", msg));
            }
        };
        let child_type = level.child_type(key)?;
        let field = level.field(key);
        if ctx.schema.index().constraint_filters.contains(child_type) {
            if key == "_" {
                compile_document_level_filter(ctx, sub_map, path, out)?;
            } else {
                let leaf = path.leaf(field.source);
                compile_constraint_filter(ctx, sub_map, &leaf, child_type, out)?;
            }
        } else {
            let next = path.push(field.source, field.reference);
            compile_object_filter(ctx, sub_map, child_type, &next, depth + 1, out)?;
        }
    }
    Ok(())
}

fn join_predicates(predicates: &[String]) -> String {
    if predicates.len() == 1 {
        return predicates[0].clone();
    }
    predicates
        .iter()
        .map(|p| format!("({p})"))
        .collect::<Vec<_>>()
        .join(" && ")
}
