//! GROQ `{ ... }` projection emitter for concrete objects, interfaces, unions,
//! references, mixed reference/inline unions, and raw JSON aliases.
//!
//! Abstract types emit collision-free 2-element array wrappers
//! `[$type_name, { ... }]` inside `select(...)` so the result shaper dispatches
//! to the exact concrete member in O(1) without relying on `__typename`.
//! Every emitted branch and field is metered against [`GraphqlLimits`] to stop
//! exponential abstract-type blowups before they occur.

use std::collections::{BTreeMap, HashSet};

use apollo_compiler::ast::Type;
use apollo_compiler::executable::{Field, Selection};
use apollo_compiler::response::JsonMap as ApolloJsonMap;
use apollo_compiler::schema::ExtendedType;
use apollo_compiler::{ExecutableDocument, Node};
use liberty_core::GraphqlLimits;
use serde_json::Value;

use super::collect::{CollectedFields, collect_fields, possible_concrete_types};
use crate::compile::limit::Limit;
use crate::compile::params::{ParamBag, write_root_attr};
use crate::compile::shape::ShapeNode;
use crate::error::CompileError;
use crate::schema::{ExecutableSchema, ReadKind};

type FieldShapes = Vec<(String, ShapeNode)>;

/// Shared compilation context and emission budget threaded through projection emission.
pub(in crate::compile) struct CompileCtx<'a> {
    pub(in crate::compile) document: &'a ExecutableDocument,
    pub(in crate::compile) schema: &'a ExecutableSchema,
    pub(in crate::compile) variables: &'a ApolloJsonMap,
    pub(in crate::compile) params: &'a mut ParamBag,
    pub(in crate::compile) limits: &'a GraphqlLimits,
    emitted_nodes: usize,
    emitted_bytes: usize,
}

impl<'a> CompileCtx<'a> {
    pub(in crate::compile) fn new(
        document: &'a ExecutableDocument,
        schema: &'a ExecutableSchema,
        variables: &'a ApolloJsonMap,
        params: &'a mut ParamBag,
        limits: &'a GraphqlLimits,
    ) -> Self {
        Self {
            document,
            schema,
            variables,
            params,
            limits,
            emitted_nodes: 0,
            emitted_bytes: 0,
        }
    }

    fn charge_node(&mut self) -> Result<(), CompileError> {
        self.emitted_nodes += 1;
        Limit::Selections.check(self.emitted_nodes, self.limits.max_selections)
    }

    fn charge_bytes(&mut self, bytes: usize) -> Result<(), CompileError> {
        self.emitted_bytes = self.emitted_bytes.saturating_add(bytes);
        let max_bytes = self.limits.max_query_bytes.saturating_mul(8);
        if self.emitted_bytes > max_bytes {
            return Err(CompileError::TooManySelections {
                selections: self.emitted_nodes.max(self.limits.max_selections + 1),
                max: self.limits.max_selections,
            });
        }
        Ok(())
    }

    fn emit_tagged_branch(
        &mut self,
        selections: &[Selection],
        concrete: &str,
    ) -> Result<Option<(String, FieldShapes)>, CompileError> {
        let Some(tag) = self.schema.index().type_tags.get(concrete) else {
            return Ok(None);
        };
        let tag_owned = tag.as_str().to_owned();
        self.charge_node()?;
        let collected = collect_fields(
            self.document,
            selections,
            concrete,
            self.schema,
            self.variables,
        )?;
        let (body, shape_fields) = compile_collected_object(self, &collected, concrete)?;
        let tag_p = self.params.bind(Value::String(tag_owned));
        let type_p = self.params.bind(Value::String(concrete.to_owned()));
        let branch = format!("_type == {tag_p} => [{type_p}, {body}]");
        self.charge_bytes(branch.len())?;
        Ok(Some((branch, shape_fields)))
    }
}

/// Compiles a selection set targeting `target_type` (object, interface, or union)
/// into a GROQ projection and its corresponding [`ShapeNode`].
pub(in crate::compile) fn compile_projection(
    ctx: &mut CompileCtx<'_>,
    selections: &[Selection],
    target_type: &str,
) -> Result<(String, ShapeNode), CompileError> {
    if matches!(
        ctx.schema.schema().types.get(target_type),
        Some(ExtendedType::Interface(_) | ExtendedType::Union(_))
    ) {
        return compile_abstract_projection(ctx, selections, target_type);
    }
    let collected = collect_fields(
        ctx.document,
        selections,
        target_type,
        ctx.schema,
        ctx.variables,
    )?;
    let (body, fields) = compile_collected_object(ctx, &collected, target_type)?;
    Ok((body, ShapeNode::Object { fields }))
}

fn compile_abstract_projection(
    ctx: &mut CompileCtx<'_>,
    selections: &[Selection],
    abstract_type: &str,
) -> Result<(String, ShapeNode), CompileError> {
    let mut branches = Vec::new();
    let mut members = BTreeMap::new();
    for concrete in possible_concrete_types(ctx.schema, abstract_type) {
        let Some((branch, shape_fields)) = ctx.emit_tagged_branch(selections, &concrete)? else {
            continue;
        };
        branches.push(branch);
        members.insert(concrete, shape_fields);
    }
    let proj = if branches.is_empty() {
        r#"{ "v": null }.v"#.to_owned()
    } else {
        format!(r#"{{ "v": select({}) }}.v"#, branches.join(", "))
    };
    Ok((proj, ShapeNode::Abstract { members }))
}

fn compile_collected_object(
    ctx: &mut CompileCtx<'_>,
    collected: &CollectedFields<'_>,
    object_type: &str,
) -> Result<(String, FieldShapes), CompileError> {
    let mut entries = Vec::with_capacity(collected.len());
    let mut shape_fields = Vec::with_capacity(collected.len());
    for (response_key, fields) in collected {
        ctx.charge_node()?;
        let (expr, child_shape) = compile_field_group(ctx, fields, object_type)?;
        let mut entry = String::with_capacity(response_key.len() + expr.len() + 4);
        liberty_groq::write_string_literal(&mut entry, response_key.as_str());
        entry.push_str(": ");
        entry.push_str(&expr);
        ctx.charge_bytes(entry.len())?;
        entries.push(entry);
        shape_fields.push((response_key.as_str().to_owned(), child_shape));
    }
    Ok((format!("{{ {} }}", entries.join(", ")), shape_fields))
}

fn compile_field_group(
    ctx: &mut CompileCtx<'_>,
    fields: &[&Node<Field>],
    parent_type: &str,
) -> Result<(String, ShapeNode), CompileError> {
    let primary = fields[0];
    if primary.name == "__typename" {
        let p = ctx.params.bind(Value::String(parent_type.to_owned()));
        return Ok((p, ShapeNode::Leaf));
    }
    let facts = ctx
        .schema
        .index()
        .fields
        .get(parent_type)
        .and_then(|m| m.get(primary.name.as_str()))
        .ok_or_else(|| CompileError::InvalidResultShape {
            problem: format!("missing schema facts for `{parent_type}.{}`", primary.name),
        })?;
    let mut attr = String::new();
    write_root_attr(&mut attr, &facts.source);
    let non_null_list = matches!(primary.ty(), Type::NonNullList(_));
    if matches!(facts.read, ReadKind::RawAlias) {
        return Ok((attr, ShapeNode::Leaf));
    }
    let merged: Vec<Selection> = fields
        .iter()
        .flat_map(|f| f.selection_set.selections.iter().cloned())
        .collect();
    if merged.is_empty() {
        let shape = if facts.list {
            ShapeNode::List {
                non_null: non_null_list,
                item: Box::new(ShapeNode::Leaf),
            }
        } else {
            ShapeNode::Leaf
        };
        return Ok((attr, shape));
    }
    let target_type = primary.ty().inner_named_type().as_str();
    compile_composite_field(
        ctx,
        &attr,
        &facts.read,
        facts.list,
        non_null_list,
        &merged,
        target_type,
    )
}

fn compile_composite_field(
    ctx: &mut CompileCtx<'_>,
    attr: &str,
    read: &ReadKind,
    is_list: bool,
    non_null_list: bool,
    merged: &[Selection],
    target_type: &str,
) -> Result<(String, ShapeNode), CompileError> {
    if let ReadKind::MixedUnion { references } = read {
        return compile_mixed_union(ctx, attr, references, non_null_list, merged, target_type);
    }
    let (sub_proj, sub_shape) = compile_projection(ctx, merged, target_type)?;
    let is_ref = matches!(read, ReadKind::Reference);
    let expr = match (is_list, is_ref) {
        (true, true) => format!("{attr}[]->{sub_proj}"),
        (false, true) => format!("{attr}->{sub_proj}"),
        (true, false) => format!("{attr}[]{sub_proj}"),
        (false, false) => format!("{attr}{sub_proj}"),
    };
    let shape = if is_list {
        ShapeNode::List {
            non_null: non_null_list,
            item: Box::new(sub_shape),
        }
    } else {
        sub_shape
    };
    Ok((expr, shape))
}

fn compile_mixed_union(
    ctx: &mut CompileCtx<'_>,
    attr: &str,
    references: &[Box<str>],
    non_null_list: bool,
    selections: &[Selection],
    union_type: &str,
) -> Result<(String, ShapeNode), CompileError> {
    let ref_set: HashSet<&str> = references.iter().map(Box::as_ref).collect();
    let mut ref_branches = Vec::new();
    let mut inline_arms = Vec::new();
    let mut members = BTreeMap::new();
    for concrete in possible_concrete_types(ctx.schema, union_type) {
        let Some((branch, shape_fields)) = ctx.emit_tagged_branch(selections, &concrete)? else {
            continue;
        };
        if ref_set.contains(concrete.as_str()) {
            ref_branches.push(branch);
        } else {
            inline_arms.push(branch);
        }
        members.insert(concrete, shape_fields);
    }
    let mut all_arms = Vec::with_capacity(inline_arms.len() + 1);
    if !ref_branches.is_empty() {
        all_arms.push(format!(
            r#"defined(_ref) => @->{{ "v": select({}) }}.v"#,
            ref_branches.join(", ")
        ));
    }
    all_arms.extend(inline_arms);
    let expr = if all_arms.is_empty() {
        format!(r#"{attr}[]{{ "v": null }}.v"#)
    } else {
        format!(r#"{attr}[]{{ "v": select({}) }}.v"#, all_arms.join(", "))
    };
    Ok((
        expr,
        ShapeNode::List {
            non_null: non_null_list,
            item: Box::new(ShapeNode::Abstract { members }),
        },
    ))
}
