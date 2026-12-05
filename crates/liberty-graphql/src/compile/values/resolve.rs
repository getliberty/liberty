//! GraphQL AST argument resolution and input coercion (single-item list
//! promotion, `ID` coercion, input objects), bounded by [`ValueBudget`].

use apollo_compiler::ast::{FloatValue, IntValue, Type, Value as AstValue};
use apollo_compiler::executable::Field;
use apollo_compiler::response::JsonMap as ApolloJsonMap;
use apollo_compiler::{Name, Node, Schema};
use liberty_core::GraphqlLimits;
use serde_json::{Map, Number, Value};

use super::convert::{ValueBudget, apollo_to_serde};
use crate::error::CompileError;
use crate::schema::ExecutableSchema;

/// Resolves a named argument on `field` against coerced `variables`, bounded by `limits`.
pub(in crate::compile) fn resolve_field_arg(
    field: &Field,
    arg_name: &str,
    schema: &ExecutableSchema,
    variables: &ApolloJsonMap,
    limits: &GraphqlLimits,
) -> Result<Option<Value>, CompileError> {
    let Some(arg_val) = field.specified_argument_by_name(arg_name) else {
        return Ok(None);
    };
    let arg_def = field.definition.argument_by_name(arg_name).ok_or_else(|| {
        CompileError::invalid_arg(
            field.name.as_str(),
            arg_name,
            format!("unknown argument `{arg_name}`"),
        )
    })?;
    let mut resolver = ArgResolver {
        schema: schema.schema(),
        variables,
        field: field.name.as_str(),
        argument: arg_name,
        budget: ValueBudget::new(limits),
    };
    resolver.resolve_ast(arg_val, &arg_def.ty, 0)
}

/// Resolves an optional integer argument (`limit` / `offset`) on `field`.
pub(in crate::compile) fn resolve_int_arg(
    field: &Field,
    arg_name: &str,
    schema: &ExecutableSchema,
    variables: &ApolloJsonMap,
    limits: &GraphqlLimits,
) -> Result<Option<i64>, CompileError> {
    match resolve_field_arg(field, arg_name, schema, variables, limits)? {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(n)) => n.as_i64().map(Some).ok_or_else(|| {
            CompileError::invalid_arg(field.name.as_str(), arg_name, "must be an integer")
        }),
        Some(_) => Err(CompileError::invalid_arg(
            field.name.as_str(),
            arg_name,
            "must be an integer",
        )),
    }
}

/// The inner named GraphQL type of `arg_name` on `field`, if defined.
pub(in crate::compile) fn arg_named_type<'a>(field: &'a Field, arg_name: &str) -> Option<&'a str> {
    field
        .definition
        .argument_by_name(arg_name)
        .map(|def| def.ty.inner_named_type().as_str())
}

struct ArgResolver<'a> {
    schema: &'a Schema,
    variables: &'a ApolloJsonMap,
    field: &'a str,
    argument: &'a str,
    budget: ValueBudget,
}

impl ArgResolver<'_> {
    fn resolve_ast(
        &mut self,
        value: &AstValue,
        ty: &Type,
        depth: usize,
    ) -> Result<Option<Value>, CompileError> {
        self.budget.enter(depth)?;
        match value {
            AstValue::Variable(name) => {
                let Some(var_val) = self.variables.get(name.as_str()) else {
                    return Ok(None);
                };
                let converted = apollo_to_serde(var_val);
                if matches!(ty, Type::List(_) | Type::NonNullList(_))
                    && !matches!(converted, Value::Null | Value::Array(_))
                {
                    return Ok(Some(Value::Array(vec![converted])));
                }
                Ok(Some(converted))
            }
            AstValue::Null => Ok(Some(Value::Null)),
            other => self.resolve_literal(other, ty, depth),
        }
    }

    fn resolve_literal(
        &mut self,
        value: &AstValue,
        ty: &Type,
        depth: usize,
    ) -> Result<Option<Value>, CompileError> {
        if let Type::List(item_ty) | Type::NonNullList(item_ty) = ty {
            return self.resolve_list(value, item_ty, depth);
        }
        let named = ty.inner_named_type().as_str();
        let resolved = match value {
            AstValue::Boolean(b) => Value::Bool(*b),
            AstValue::Int(i) => self.resolve_int(i, named == "ID")?,
            AstValue::Float(f) => self.resolve_float(f)?,
            AstValue::String(s) => Value::String(s.clone()),
            AstValue::Enum(e) => Value::String(e.as_str().to_owned()),
            AstValue::Object(entries) => self.resolve_object(entries, named, depth)?,
            AstValue::List(items) => self.resolve_untyped_items(items, depth)?,
            AstValue::Null | AstValue::Variable(_) => Value::Null,
        };
        Ok(Some(resolved))
    }

    fn resolve_list(
        &mut self,
        value: &AstValue,
        item_ty: &Type,
        depth: usize,
    ) -> Result<Option<Value>, CompileError> {
        match value {
            AstValue::List(items) => {
                let mut out = Vec::with_capacity(items.len());
                for item in items {
                    let resolved = self
                        .resolve_ast(item, item_ty, depth + 1)?
                        .unwrap_or(Value::Null);
                    out.push(resolved);
                }
                Ok(Some(Value::Array(out)))
            }
            single => match self.resolve_ast(single, item_ty, depth + 1)? {
                None => Ok(None),
                Some(Value::Null) => Ok(Some(Value::Null)),
                Some(item) => Ok(Some(Value::Array(vec![item]))),
            },
        }
    }

    fn resolve_object(
        &mut self,
        entries: &[(Name, Node<AstValue>)],
        type_name: &str,
        depth: usize,
    ) -> Result<Value, CompileError> {
        let input_def = self.schema.get_input_object(type_name);
        let mut map = Map::with_capacity(entries.len());
        for (k, v) in entries {
            let field_ty = input_def
                .and_then(|def| def.fields.get(k))
                .map(|f| f.ty.as_ref());
            let resolved = match field_ty {
                Some(fty) => self.resolve_ast(v, fty, depth + 1)?,
                None => self.resolve_untyped(v, depth + 1)?,
            };
            if let Some(val) = resolved {
                map.insert(k.as_str().to_owned(), val);
            }
        }
        Ok(Value::Object(map))
    }

    fn resolve_untyped(
        &mut self,
        value: &AstValue,
        depth: usize,
    ) -> Result<Option<Value>, CompileError> {
        self.budget.enter(depth)?;
        match value {
            AstValue::Variable(name) => Ok(self.variables.get(name.as_str()).map(apollo_to_serde)),
            AstValue::Null => Ok(Some(Value::Null)),
            AstValue::Boolean(b) => Ok(Some(Value::Bool(*b))),
            AstValue::Int(i) => self.resolve_int(i, false).map(Some),
            AstValue::Float(f) => self.resolve_float(f).map(Some),
            AstValue::String(s) => Ok(Some(Value::String(s.clone()))),
            AstValue::Enum(e) => Ok(Some(Value::String(e.as_str().to_owned()))),
            AstValue::List(items) => self.resolve_untyped_items(items, depth).map(Some),
            AstValue::Object(entries) => {
                let mut map = Map::with_capacity(entries.len());
                for (k, v) in entries {
                    if let Some(val) = self.resolve_untyped(v, depth + 1)? {
                        map.insert(k.as_str().to_owned(), val);
                    }
                }
                Ok(Some(Value::Object(map)))
            }
        }
    }

    /// A list literal without a declared item type, at `depth`: each item
    /// resolved untyped one level deeper, an unbound variable as `null`.
    fn resolve_untyped_items(
        &mut self,
        items: &[Node<AstValue>],
        depth: usize,
    ) -> Result<Value, CompileError> {
        let mut out = Vec::with_capacity(items.len());
        for item in items {
            let resolved = self.resolve_untyped(item, depth + 1)?;
            out.push(resolved.unwrap_or(Value::Null));
        }
        Ok(Value::Array(out))
    }

    fn resolve_int(&self, i: &IntValue, as_id: bool) -> Result<Value, CompileError> {
        if as_id {
            return Ok(Value::String(i.as_str().to_owned()));
        }
        let parsed = i.try_to_i32().map_err(|e| {
            CompileError::invalid_arg(
                self.field,
                self.argument,
                format!("invalid Int literal: {e}"),
            )
        })?;
        Ok(Value::Number(i64::from(parsed).into()))
    }

    fn resolve_float(&self, f: &FloatValue) -> Result<Value, CompileError> {
        let float = f.try_to_f64().map_err(|e| {
            CompileError::invalid_arg(
                self.field,
                self.argument,
                format!("invalid Float literal: {e}"),
            )
        })?;
        let parsed = Number::from_f64(float).ok_or_else(|| {
            CompileError::invalid_arg(self.field, self.argument, "non-finite Float literal")
        })?;
        Ok(Value::Number(parsed))
    }
}
