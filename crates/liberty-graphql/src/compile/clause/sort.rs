//! `sort` (`| order(...)`) and `limit`/`offset` slice compilation for
//! `all<Type>` root queries, bounded by [`GraphqlLimits`].

use liberty_core::GraphqlLimits;
use serde_json::{Map, Value};

use super::input::{InputArg, InputField, InputLevel};
use crate::compile::limit::Limit;
use crate::compile::params::{ParamBag, append_member_attr};
use crate::error::CompileError;
use crate::schema::ExecutableSchema;

struct SortCtx<'a> {
    schema: &'a ExecutableSchema,
    limits: &'a GraphqlLimits,
    field_name: &'a str,
}

/// Compiles a GraphQL `sort` argument into a GROQ ` | order(...)` clause.
pub(in crate::compile) fn compile_sort(
    sort_arg: Option<&Value>,
    sort_type: Option<&str>,
    schema: &ExecutableSchema,
    limits: &GraphqlLimits,
    field_name: &str,
) -> Result<Option<String>, CompileError> {
    let Some(type_name) = sort_type else {
        return Ok(None);
    };
    let items = match sort_arg {
        None | Some(Value::Null) => return Ok(None),
        Some(Value::Array(items)) => items,
        Some(_) => {
            return Err(CompileError::invalid_arg(
                field_name,
                "sort",
                "expected list of sorting input objects",
            ));
        }
    };
    let ctx = SortCtx {
        schema,
        limits,
        field_name,
    };
    let mut keys = Vec::new();
    for item in items {
        match item {
            Value::Null => {}
            Value::Object(map) => {
                collect_sort_keys(&ctx, map, type_name, "", false, 0, &mut keys)?;
            }
            _ => {
                return Err(CompileError::invalid_arg(
                    field_name,
                    "sort",
                    "expected sorting input object",
                ));
            }
        }
    }
    Ok((!keys.is_empty()).then(|| format!(" | order({})", keys.join(", "))))
}

fn collect_sort_keys(
    ctx: &SortCtx<'_>,
    map: &Map<String, Value>,
    input_type_name: &str,
    prefix: &str,
    after_deref: bool,
    depth: usize,
    out: &mut Vec<String>,
) -> Result<(), CompileError> {
    let level = InputLevel::enter(
        ctx.schema,
        ctx.limits,
        ctx.field_name,
        InputArg::Sort,
        input_type_name,
        depth,
    )?;
    for (key, value) in map {
        if value.is_null() {
            continue;
        }
        let InputField { source, reference } = level.field(key);
        let mut path = String::with_capacity(prefix.len() + source.len() + 4);
        append_member_attr(&mut path, prefix, source, after_deref);
        match value {
            Value::String(dir) => {
                Limit::Selections.check(out.len() + 1, ctx.limits.max_selections)?;
                out.push(format!("{path} {}", parse_sort_dir(dir, ctx.field_name)?));
            }
            Value::Object(nested) => {
                let child_type = level.child_type(key)?;
                if reference {
                    path.push_str("->");
                }
                collect_sort_keys(ctx, nested, child_type, &path, reference, depth + 1, out)?;
            }
            _ => {
                let msg = format!("unexpected value for sorting field `{key}`");
                return Err(CompileError::invalid_arg(ctx.field_name, "sort", msg));
            }
        }
    }
    Ok(())
}

fn parse_sort_dir(dir: &str, field_name: &str) -> Result<&'static str, CompileError> {
    match dir {
        "ASC" => Ok("asc"),
        "DESC" => Ok("desc"),
        other => Err(CompileError::invalid_arg(
            field_name,
            "sort",
            format!("invalid sort direction `{other}`"),
        )),
    }
}

/// Compiles `offset` and `limit` into a parameterized GROQ slice (`[$p0...$p1]`
/// or `[$p0..-1]`). Rejects negative bounds with [`CompileError::InvalidArgument`].
pub(in crate::compile) fn compile_slice(
    offset: Option<i64>,
    limit: Option<i64>,
    params: &mut ParamBag,
    field_name: &str,
) -> Result<Option<String>, CompileError> {
    if let Some(off) = offset
        && off < 0
    {
        return Err(CompileError::invalid_arg(
            field_name,
            "offset",
            format!("offset must be non-negative, got {off}"),
        ));
    }
    if let Some(lim) = limit
        && lim < 0
    {
        return Err(CompileError::invalid_arg(
            field_name,
            "limit",
            format!("limit must be non-negative, got {lim}"),
        ));
    }
    match (offset, limit) {
        (None | Some(0), None) => Ok(None),
        (Some(off), None) => {
            let start = params.bind(Value::Number(off.into()));
            Ok(Some(format!("[{start}..-1]")))
        }
        (off_opt, Some(lim)) => {
            let off = off_opt.unwrap_or(0);
            let end = off.checked_add(lim).ok_or_else(|| {
                CompileError::invalid_arg(field_name, "limit", "offset + limit overflows")
            })?;
            let p_start = params.bind(Value::Number(off.into()));
            let p_end = params.bind(Value::Number(end.into()));
            Ok(Some(format!("[{p_start}...{p_end}]")))
        }
    }
}
