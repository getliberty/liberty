//! Leaf filter operators: scalar constraint operators (`eq`, `neq`, `gt`, `gte`,
//! `lt`, `lte`, `in`, not-in, `matches`, `is_defined`), `DateTime` instant guards,
//! and document-level `Sanity_DocumentFilter` (`references`, `is_draft`).

use liberty_core::GraphqlLimits;
use serde_json::{Map, Value};

use super::filter::{FilterCtx, FilterPath};
use crate::compile::limit::Limit;
use crate::compile::params::ParamBag;
use crate::error::CompileError;

pub(super) fn push_predicate(
    predicates: &mut Vec<String>,
    predicate: String,
    limits: &GraphqlLimits,
) -> Result<(), CompileError> {
    Limit::Selections.check(predicates.len() + 1, limits.max_selections)?;
    predicates.push(predicate);
    Ok(())
}

pub(super) fn compile_document_level_filter(
    ctx: &mut FilterCtx<'_>,
    map: &Map<String, Value>,
    path: &FilterPath,
    out: &mut Vec<String>,
) -> Result<(), CompileError> {
    for (op, value) in map {
        if value.is_null() {
            continue;
        }
        let pred = match op.as_str() {
            "references" => {
                let p = ctx.params.bind(value.clone());
                if path.is_root() {
                    format!("references({p})")
                } else {
                    format!("count([{}][references({p})]) > 0", path.expr())
                }
            }
            "is_draft" => {
                let flag = value.as_bool().ok_or_else(|| {
                    CompileError::invalid_arg(
                        ctx.field_name,
                        "where",
                        "`is_draft` expects a Boolean",
                    )
                })?;
                let id = path.leaf("_id");
                if flag {
                    format!(r#"{id} in path("drafts.**")"#)
                } else {
                    format!(r#"!({id} in path("drafts.**"))"#)
                }
            }
            other => {
                let msg = format!("unsupported document filter operator `{other}`");
                return Err(CompileError::invalid_arg(ctx.field_name, "where", msg));
            }
        };
        push_predicate(out, pred, ctx.limits)?;
    }
    Ok(())
}

pub(super) fn compile_constraint_filter(
    ctx: &mut FilterCtx<'_>,
    map: &Map<String, Value>,
    leaf: &str,
    filter_type: &str,
    out: &mut Vec<String>,
) -> Result<(), CompileError> {
    let is_dt = ctx
        .schema
        .schema()
        .get_input_object(filter_type)
        .and_then(|def| def.fields.get("eq"))
        .is_some_and(|f| f.ty.inner_named_type().as_str() == "DateTime");
    for (op, value) in map {
        if let Some(pred) = compile_operator(op, value, leaf, is_dt, ctx.params, ctx.field_name)? {
            push_predicate(out, pred, ctx.limits)?;
        }
    }
    Ok(())
}

fn compile_operator(
    op: &str,
    value: &Value,
    leaf: &str,
    is_datetime: bool,
    params: &mut ParamBag,
    field_name: &str,
) -> Result<Option<String>, CompileError> {
    match op {
        "eq" => Ok(Some(cmp_expr("==", leaf, value, is_datetime, params))),
        "neq" => Ok(Some(cmp_expr("!=", leaf, value, is_datetime, params))),
        "gt" | "gte" | "lt" | "lte" if !value.is_null() => {
            let sym = match op {
                "gt" => ">",
                "gte" => ">=",
                "lt" => "<",
                _ => "<=",
            };
            Ok(Some(cmp_expr(sym, leaf, value, is_datetime, params)))
        }
        "is_defined" if !value.is_null() => {
            let flag = value.as_bool().ok_or_else(|| {
                CompileError::invalid_arg(field_name, "where", "`is_defined` expects a Boolean")
            })?;
            Ok(Some(if flag {
                format!("defined({leaf})")
            } else {
                format!("!defined({leaf})")
            }))
        }
        "gt" | "gte" | "lt" | "lte" | "is_defined" => Ok(None),
        "in" => Ok((!value.is_null()).then(|| format!("{leaf} in {}", params.bind(value.clone())))),
        "nin" | "not_in" => {
            Ok((!value.is_null()).then(|| format!("!({leaf} in {})", params.bind(value.clone()))))
        }
        "matches" => {
            Ok((!value.is_null()).then(|| format!("{leaf} match {}", params.bind(value.clone()))))
        }
        other => Err(CompileError::invalid_arg(
            field_name,
            "where",
            format!("unsupported filter operator `{other}`"),
        )),
    }
}

fn cmp_expr(
    sym: &str,
    leaf: &str,
    value: &Value,
    is_datetime: bool,
    params: &mut ParamBag,
) -> String {
    let p = params.bind(value.clone());
    if is_datetime && !value.is_null() {
        format!("defined(dateTime({p})) && dateTime({leaf}) {sym} dateTime({p})")
    } else {
        format!("{leaf} {sym} {p}")
    }
}
