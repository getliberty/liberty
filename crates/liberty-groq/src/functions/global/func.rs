//! The global function enum and its dispatch, with the small functions
//! (`count`, `coalesce`, `defined`, …), ported from groq-js
//! `src/evaluator/functions/global.ts` (03efc92) and GROQ spec §11.
//!
//! Every function here evaluates only the arguments it needs, in order;
//! a type mismatch is `null` (spec §11), never an error. `select`,
//! `before` and `after` never reach this file: lowering turns them into
//! `Select` and `Context` nodes. `boost` is read by `score()`
//! (`pipe::score`); evaluated anywhere else it fails, as in groq-js.

use liberty_value::NumberText;

use super::references::references;
use super::round::round;
use crate::eval::{Consumer, Evaluator, Flow, text_bytes};
use crate::functions::{Call, Library, datetime};
use crate::ir::Node;
use crate::source::DocumentSource;
use crate::value::PathPattern;
use crate::value::{DateTime, Value};
use crate::{Error, Invariant, RuntimeKind};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GlobalFunc {
    Coalesce,
    Count,
    DateTime,
    Defined,
    /// Legacy `defined()`: an empty array or object is not defined either.
    DefinedNonEmpty,
    Identity,
    Length,
    Path,
    /// Legacy only: two paths or strings joined with `.`.
    JoinPaths,
    String,
    References,
    Round,
    Now,
    Boost,
    Select,
    Before,
    After,
}

pub(crate) struct GlobalLib;

impl Library for GlobalLib {
    type Func = GlobalFunc;

    fn call<S: DocumentSource + ?Sized>(
        func: Self::Func,
        call: &Call<'_, '_>,
        ev: &mut Evaluator<'_, S>,
    ) -> Result<Value, Error> {
        match func {
            GlobalFunc::Coalesce => coalesce(call, ev),
            GlobalFunc::Count => count(call, ev),
            GlobalFunc::DateTime => date_time(call, ev),
            GlobalFunc::Defined => Ok(Value::Bool(!arg(call, ev, 0)?.is_null())),
            GlobalFunc::DefinedNonEmpty => Ok(Value::Bool(match arg(call, ev, 0)? {
                Value::Null => false,
                Value::Array(items) => !items.is_empty(),
                Value::Object(attributes) => !attributes.is_empty(),
                _ => true,
            })),
            GlobalFunc::Identity => Ok(ev
                .context()
                .identity
                .as_ref()
                .map_or(Value::Null, |identity| Value::String(identity.clone()))),
            GlobalFunc::Length => {
                let value = arg(call, ev, 0)?;
                // Counting code points reads the whole text.
                ev.read(text_bytes(&value))?;
                Ok(length(&value))
            }
            GlobalFunc::Path => match arg(call, ev, 0)? {
                Value::String(text) => built_path(ev, &[&text], || Value::path(&text)),
                _ => Ok(Value::Null),
            },
            GlobalFunc::JoinPaths => join_paths(call, ev),
            GlobalFunc::String => Ok(string(&arg(call, ev, 0)?)),
            GlobalFunc::References => references(call, ev),
            GlobalFunc::Round => round_call(call, ev),
            GlobalFunc::Now => Ok(Value::string(datetime::iso_string(ev.context().now))),
            // groq-js `global.ts:185-188`: only `score()` interprets boost.
            // Lowering rejects `boost()` outside `score()`, and `score()`
            // scores it structurally; under another operator it is a value.
            GlobalFunc::Boost => Err(Error::Runtime {
                kind: RuntimeKind::BoostAsValue,
                span: call.span.into(),
            }),
            GlobalFunc::Select | GlobalFunc::Before | GlobalFunc::After => {
                Err(Error::internal(Invariant::LoweredAway, call.span))
            }
        }
    }
}

/// Evaluates argument `index`; lowering checked the arity.
fn arg<S: DocumentSource + ?Sized>(
    call: &Call<'_, '_>,
    ev: &mut Evaluator<'_, S>,
    index: usize,
) -> Result<Value, Error> {
    let node = call.args.get(index).ok_or_else(|| {
        let count = Invariant::ArgumentCount {
            expected: index + 1,
            got: call.args.len(),
        };
        Error::internal(count, call.span)
    })?;
    ev.eval(node, call.scope)
}

/// The first non-null argument; later arguments are not evaluated
/// (groq-js `global.ts:31-51`).
fn coalesce<S: DocumentSource + ?Sized>(
    call: &Call<'_, '_>,
    ev: &mut Evaluator<'_, S>,
) -> Result<Value, Error> {
    for node in call.args {
        let value = ev.eval(node, call.scope)?;
        if !value.is_null() {
            return Ok(value);
        }
    }
    Ok(Value::Null)
}

/// The number of elements, streamed: nothing is materialised, so
/// `count(*[…])` runs in `O(1)` memory.
fn count<S: DocumentSource + ?Sized>(
    call: &Call<'_, '_>,
    ev: &mut Evaluator<'_, S>,
) -> Result<Value, Error> {
    let node = single(call)?;
    let mut n: u64 = 0;
    // A step per element (SEC-15), as `math::*` pays: the array may be a
    // value built once and counted per document.
    let mut add = |ev: &mut Evaluator<'_, S>, _: Value| {
        ev.visit(1)?;
        n += 1;
        Ok(Flow::Continue(()))
    };
    let is_array = ev.each(node, call.scope, &mut add, Consumer::Whole)?;
    #[expect(clippy::cast_precision_loss, reason = "counts stay below 2^53")]
    let n = n as f64;
    Ok(if is_array {
        Value::number(n)
    } else {
        Value::Null
    })
}

/// `dateTime(v)`: a datetime as it is, a string parsed (null when it is
/// not one), anything else null.
fn date_time<S: DocumentSource + ?Sized>(
    call: &Call<'_, '_>,
    ev: &mut Evaluator<'_, S>,
) -> Result<Value, Error> {
    Ok(match arg(call, ev, 0)? {
        instant @ Value::DateTime(_) => instant,
        Value::String(text) => {
            // Parsing may read the whole text (a long fraction).
            ev.read(text.len())?;
            DateTime::parse(&text).map_or(Value::Null, Value::from)
        }
        _ => Value::Null,
    })
}

/// Legacy `joinPaths(head, tail)`: the path `head.tail`.
fn join_paths<S: DocumentSource + ?Sized>(
    call: &Call<'_, '_>,
    ev: &mut Evaluator<'_, S>,
) -> Result<Value, Error> {
    let head = arg(call, ev, 0)?;
    let tail = arg(call, ev, 1)?;
    match (path_text(&head), path_text(&tail)) {
        (Some(head), Some(tail)) => {
            built_path(ev, &[head, tail], || Value::path(&format!("{head}.{tail}")))
        }
        _ => Ok(Value::Null),
    }
}

/// `round(num)` and `round(num, precision)`.
fn round_call<S: DocumentSource + ?Sized>(
    call: &Call<'_, '_>,
    ev: &mut Evaluator<'_, S>,
) -> Result<Value, Error> {
    let num = arg(call, ev, 0)?;
    let precision = match call.args.get(1) {
        Some(node) => Some(ev.eval(node, call.scope)?),
        None => None,
    };
    round(&num, precision.as_ref()).map_err(|invariant| Error::internal(invariant, call.span))
}

fn single<'e>(call: &Call<'e, '_>) -> Result<&'e Node, Error> {
    let [node] = call.args::<1>()?;
    Ok(node)
}

/// Strings count Unicode code points (groq-js `countUTF8` skips high
/// surrogates of UTF-16, which is the same count), arrays their elements.
#[expect(clippy::cast_precision_loss, reason = "lengths stay below 2^53")]
fn length(value: &Value) -> Value {
    match value {
        Value::String(text) => Value::number(text.chars().count() as f64),
        Value::Array(items) => Value::number(items.len() as f64),
        _ => Value::Null,
    }
}

/// The text `joinPaths(a, b)` joins of a path or a string (legacy GROQ);
/// `None` for anything else, which makes the result null.
fn path_text(value: &Value) -> Option<&str> {
    match value {
        Value::String(text) => Some(text),
        Value::Path(pattern) => Some(pattern.as_str()),
        _ => None,
    }
}

/// The path of `parts` joined with `.`, charged before `build` copies and
/// compiles it (SEC-1, review C3): a unit of work per byte, and the bytes
/// the compiled pattern holds ([`PathPattern::measure`]).
fn built_path<S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'_, S>,
    parts: &[&str],
    build: impl FnOnce() -> Value,
) -> Result<Value, Error> {
    let (len, held) = PathPattern::measure(parts);
    ev.work(len)?;
    ev.text(held)?;
    Ok(build())
}

/// JavaScript's `${value}` for numbers, strings, booleans and datetimes
/// (groq-js `global.ts:111-124`); null for everything else.
fn string(value: &Value) -> Value {
    match value {
        Value::Number(n) => Value::string(NumberText::new().string(*n)),
        Value::String(_) => value.clone(),
        Value::Bool(b) => Value::string(if *b { "true" } else { "false" }),
        Value::DateTime(instant) => Value::string(instant.to_string()),
        Value::Null | Value::Array(_) | Value::Object(_) | Value::Path(_) => Value::Null,
    }
}
