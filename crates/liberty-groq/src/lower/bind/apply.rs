//! Binding parameters: either a zero-clone [`BoundParams`] table over the
//! shared `&Ir` when no structural rewrite or param-only fold is needed
//! (`Ir::direct_params`, `groq/bind-clones-ir`), or cloning and refolding the
//! IR for `ParamBracket`, `param_keys`, defaults or foldable param expressions.
//!
//! Each parameter is converted to a [`Value`] once and shared by every
//! use (SEC-1): a query that names a large parameter N times holds it once,
//! not N copies.

use std::borrow::Cow;
use std::collections::HashMap;

use super::super::deferred;
use super::super::fold::Folding;
use crate::eval::{BoundParams, Budget, EvalContext, MATCH_DIALECTS, match_dialect_index};
use crate::ir::{Ir, Node, NodeKind, ParamSlot};
use crate::semantics::{MatchPattern, MatchRules};
use crate::value::Value;
use crate::{Error, Params, ValidationKind};

/// The IR ready to evaluate together with any directly bound parameters.
#[derive(Debug)]
pub(crate) struct BoundIr<'q> {
    pub(crate) ir: Cow<'q, Ir>,
    pub(crate) params: BoundParams,
}

/// `ir` bound to `cx.params`: borrowed with zero IR clone when the query has
/// no parameters or satisfies `ir.direct_params` and all live parameters are
/// supplied; otherwise cloned, substituted and refolded under `cx`'s limits.
pub(crate) fn bind<'q>(
    ir: &'q Ir,
    cx: &EvalContext,
    budget: &mut Budget,
) -> Result<BoundIr<'q>, Error> {
    if ir.params.is_empty() {
        return Ok(BoundIr {
            ir: Cow::Borrowed(ir),
            params: BoundParams::default(),
        });
    }
    if ir.direct_params
        && let Some(params) = bind_direct(ir, cx)?
    {
        return Ok(BoundIr {
            ir: Cow::Borrowed(ir),
            params,
        });
    }
    bind_cloned(ir, cx, budget)
}

/// Builds a [`BoundParams`] table without cloning `ir`. Returns `Ok(None)`
/// when a missing live parameter has a default expression in `ir.param_defaults`
/// (e.g. legacy `$identity`), so the caller falls back to substitution.
fn bind_direct(ir: &Ir, cx: &EvalContext) -> Result<Option<BoundParams>, Error> {
    let mut values = Vec::with_capacity(ir.params.len());
    let any_match = ir.params.iter().any(|s| s.live && s.match_use.any());
    let mut matches = if any_match {
        vec![None; ir.params.len() * MATCH_DIALECTS]
    } else {
        Vec::new()
    };
    for (i, slot) in ir.params.iter().enumerate() {
        if !slot.live {
            values.push(Value::Null);
            continue;
        }
        let Some(json) = cx.params.get(&*slot.name) else {
            if ir.param_defaults.iter().any(|(k, _)| **k == *slot.name) {
                return Ok(None);
            }
            return Err(Error::validation(
                ValidationKind::UndefinedParameter,
                slot.span,
            ));
        };
        let value = Value::from(json);
        let base = i * MATCH_DIALECTS;
        if slot.match_use.modern {
            matches[base + match_dialect_index(MatchRules::Modern)] =
                MatchPattern::compile(&value, MatchRules::Modern);
        }
        if slot.match_use.legacy {
            matches[base + match_dialect_index(MatchRules::Legacy)] =
                MatchPattern::compile(&value, MatchRules::Legacy);
        }
        if slot.match_use.text_query {
            matches[base + match_dialect_index(MatchRules::TextQuery)] =
                MatchPattern::compile(&value, MatchRules::TextQuery);
        }
        values.push(value);
    }
    Ok(Some(BoundParams::new(values, matches)))
}

fn bind_cloned<'q>(
    ir: &'q Ir,
    cx: &EvalContext,
    budget: &mut Budget,
) -> Result<BoundIr<'q>, Error> {
    let mut bound = ir.clone();
    let defaults = std::mem::take(&mut bound.param_defaults);
    let mut values = Values {
        params: &cx.params,
        slots: &ir.params,
        defaults: &defaults,
        converted: HashMap::new(),
    };
    let folding = Folding::new(cx.limits, cx.deadline.clone());
    let mut pass = folding.pass(std::mem::replace(budget, Budget::new(cx.limits)));
    for (index, entry) in &mut bound.param_keys {
        substitute(index, &mut values)?;
        pass.fold(index);
        if matches!(index.kind, NodeKind::Const(Value::String(_))) {
            return Err(Error::validation(
                ValidationKind::UnnamedObjectAttribute,
                *entry,
            ));
        }
    }
    substitute(&mut bound.root, &mut values)?;
    pass.fold(&mut bound.root);
    *budget = pass.finish();
    Ok(BoundIr {
        ir: Cow::Owned(bound),
        params: BoundParams::default(),
    })
}

/// The supplied parameters, each converted on its first use, and the
/// defaults of those not supplied.
struct Values<'p> {
    params: &'p Params,
    slots: &'p [ParamSlot],
    defaults: &'p [(Box<str>, Node)],
    converted: HashMap<&'p str, Value>,
}

impl<'p> Values<'p> {
    fn name(&self, slot: usize) -> Option<&'p str> {
        self.slots.get(slot).map(|s| &*s.name)
    }

    fn supplied(&mut self, name: &str) -> Option<Value> {
        let (name, json) = self.params.get_key_value(name)?;
        let value = self
            .converted
            .entry(name.as_str())
            .or_insert_with(|| Value::from(json));
        Some(value.clone())
    }

    fn default(&self, name: &str) -> Option<&Node> {
        self.defaults
            .iter()
            .find(|(key, _)| &**key == name)
            .map(|(_, node)| node)
    }
}

fn substitute(node: &mut Node, values: &mut Values<'_>) -> Result<bool, Error> {
    let mut resolved_bracket = false;
    node.try_for_each_child_mut(&mut |child| {
        if substitute(child, values)? {
            resolved_bracket = true;
        }
        Ok::<(), Error>(())
    })?;
    let span = node.span;
    if let NodeKind::Param(slot) = node.kind {
        let name = values
            .name(slot)
            .ok_or_else(|| Error::internal(crate::Invariant::UnboundParameter, span))?;
        if let Some(value) = values.supplied(name) {
            node.kind = NodeKind::Const(value);
        } else if let Some(default) = values.default(name) {
            node.kind = default.kind.clone();
        } else {
            return Err(Error::validation(ValidationKind::UndefinedParameter, span));
        }
    } else if let NodeKind::ParamBracket { base, index } = &mut node.kind {
        let placeholder = || Box::new(Node::new(NodeKind::Const(Value::Null), span));
        let base = std::mem::replace(base, placeholder());
        let index = std::mem::replace(index, placeholder());
        *node = deferred::resolve_bound(*base, *index, span)?;
        resolved_bracket = true;
    } else if resolved_bracket
        && let NodeKind::Map {
            body, deref_paths, ..
        } = &mut node.kind
    {
        *deref_paths = crate::ir::deref_paths(body);
    }
    Ok(resolved_bracket)
}

#[cfg(test)]
mod tests {
    use std::borrow::Cow;

    use serde_json::json;

    use super::BoundIr;
    use crate::eval::{Budget, EvalContext};
    use crate::ir::{Ir, NodeKind};
    use crate::lower::expr::lowerer::lower_default as lower;
    use crate::value::{DateTime, Value};
    use crate::{Error, Params, ParseOptions, ValidationKind, syntax};

    fn ir(query: &str) -> Ir {
        let program = syntax::testing::parse(query).unwrap_or_else(|e| panic!("{e}"));
        lower(&program, &ParseOptions::default()).unwrap_or_else(|e| panic!("{e}"))
    }

    fn bind<'q>(ir: &'q Ir, params: &Params) -> Result<BoundIr<'q>, Error> {
        let mut cx = EvalContext::new(DateTime::EPOCH);
        cx.params = params.clone();
        super::bind(ir, &cx, &mut Budget::new(cx.limits))
    }

    /// A parameter used twice is converted once: both uses share its text.
    #[test]
    fn parameters_are_converted_once() {
        let ir = ir("[$p, $p]");
        let mut params = Params::new();
        params.insert("p".into(), json!("x".repeat(100)));
        let bound = bind(&ir, &params).unwrap_or_else(|e| panic!("{e}"));
        let NodeKind::Const(Value::Array(items)) = &bound.ir.root.kind else {
            panic!("not folded: {:?}", bound.ir.root.kind);
        };
        let [Value::String(a), Value::String(b)] = &**items else {
            panic!("not two strings: {items:?}");
        };
        assert!(std::sync::Arc::ptr_eq(a, b));
    }

    #[test]
    fn borrows_without_parameters() {
        let ir = ir("1 + 1");
        assert!(matches!(
            bind(&ir, &Params::new()),
            Ok(BoundIr {
                ir: Cow::Borrowed(_),
                ..
            })
        ));
    }

    #[test]
    fn borrows_filter_with_direct_parameters() {
        let ir = ir("*[_type == $type && title match $q && !(_id in $ids)]");
        let mut params = Params::new();
        params.insert("type".into(), json!("post"));
        params.insert("q".into(), json!("groq*"));
        params.insert("ids".into(), json!(["a"]));
        let bound = bind(&ir, &params).unwrap_or_else(|e| panic!("{e}"));
        assert!(matches!(bound.ir, Cow::Borrowed(_)));
    }

    #[test]
    fn substitutes_and_refolds() {
        let ir = ir("$a + $b * 2");
        let mut params = Params::new();
        params.insert("a".into(), json!(1));
        params.insert("b".into(), json!(3));
        let bound = bind(&ir, &params).unwrap_or_else(|e| panic!("{e}"));
        match &bound.ir.root.kind {
            NodeKind::Const(value) => assert_eq!(value.to_json(), json!(7)),
            other => panic!("not folded: {other:?}"),
        }
    }

    #[test]
    fn implicit_keys_through_a_parameter_attribute_name_nothing() {
        let ir = ir("{a[$p]}");
        let mut params = Params::new();
        params.insert("p".into(), json!(0));
        assert!(bind(&ir, &params).is_ok());
        params.insert("p".into(), json!("x"));
        match bind(&ir, &params) {
            Err(Error::Validation { kind, span }) => {
                assert_eq!(kind, ValidationKind::UnnamedObjectAttribute);
                assert_eq!(span, 1..6);
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn unbound_parameters_are_validation_errors() {
        let ir = ir("1 + $missing");
        match bind(&ir, &Params::new()) {
            Err(Error::Validation { kind, span }) => {
                assert_eq!(kind, ValidationKind::UndefinedParameter);
                assert_eq!(span, 4..12);
            }
            other => panic!("unexpected {other:?}"),
        }
    }
}
