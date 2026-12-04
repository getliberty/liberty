//! The `geo::` namespace and global `geo()` (spec §14 "Geography
//! Extension"). groq-js only has stubs that throw
//! (`src/evaluator/functions/geo.ts`), so the spec and the hosted Content
//! Lake's results are the reference. Every function returns `null` when an
//! argument is not a geo value (a GROQ type error, spec §14).
//!
//! Constant arguments: a call whose arguments are all constant is folded at
//! lower time (`lower::fold`, every geo function is pure), so `geo({...})`
//! and `geo::contains(<literal>, <literal>)` cost nothing per document. A
//! call with some constant arguments (`geo::contains(<polygon>, location)`)
//! converts them to geometries once ([`prepare`]), not per document.

use geo::{CoordsIter, Geometry};

use super::coerce::{lat_lng_point, to_geometry, to_value};
use super::contains::contains;
use super::distance::distance;
use super::intersects::intersects;
use crate::Error;
use crate::eval::{Evaluator, Shape};
use crate::functions::{Call, Library, Prepared};
use crate::ir::Node;
use crate::source::DocumentSource;
use crate::value::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GeoFunc {
    LatLng,
    Contains,
    Intersects,
    Distance,
    Geo,
}

pub(crate) struct GeoLib;

impl Library for GeoLib {
    type Func = GeoFunc;

    fn call<S: DocumentSource + ?Sized>(
        func: Self::Func,
        call: &Call<'_, '_>,
        ev: &mut Evaluator<'_, S>,
    ) -> Result<Value, Error> {
        match func {
            GeoFunc::Geo => {
                let [value] = call.args::<1>()?;
                let value = ev.eval(value, call.scope)?;
                // Converted, then built back as values: at most its size.
                let nodes = geometry_nodes(&value);
                ev.visit(nodes)?;
                ev.output(nodes)?;
                let geometry = to_geometry(&value);
                Ok(geometry.map_or(Value::Null, |g| to_value(&g)))
            }
            GeoFunc::LatLng => {
                let (lat, lng) = pair(ev, call, Value::as_number)?;
                let point = lat.zip(lng).and_then(|(lat, lng)| lat_lng_point(lat, lng));
                Ok(point.map_or(Value::Null, |p| to_value(&Geometry::Point(p))))
            }
            GeoFunc::Contains => predicate(ev, call, contains),
            GeoFunc::Intersects => predicate(ev, call, intersects),
            GeoFunc::Distance => {
                let metres = geometries(ev, call, |a, b| {
                    distance(a, b).map_or(Value::Null, Value::number)
                })?;
                Ok(metres.unwrap_or(Value::Null))
            }
        }
    }
}

/// The arguments of a two-geometry function (`contains`, `intersects`,
/// `distance`), each converted once if it is constant.
#[derive(Debug)]
pub(crate) struct GeoArgs([Arg; 2]);

/// One argument of [`GeoArgs`].
#[derive(Debug)]
enum Arg {
    /// Evaluated and converted per call.
    Dynamic,
    /// Constant: its geometry, `None` when it is not a geo value.
    Constant(Option<Geometry<f64>>),
}

/// Converts the constant arguments of a two-geometry call; `None` when
/// there are none (or the function takes no geometries).
pub(crate) fn prepare(func: GeoFunc, args: &[Node]) -> Option<GeoArgs> {
    match func {
        GeoFunc::Contains | GeoFunc::Intersects | GeoFunc::Distance => {}
        GeoFunc::LatLng | GeoFunc::Geo => return None,
    }
    let [first, second] = args else {
        return None;
    };
    let arg = |node: &Node| {
        node.as_const()
            .map_or(Arg::Dynamic, |value| Arg::Constant(to_geometry(value)))
    };
    let prepared = [arg(first), arg(second)];
    let any_constant = prepared.iter().any(|arg| matches!(arg, Arg::Constant(_)));
    any_constant.then_some(GeoArgs(prepared))
}

/// A boolean predicate over two geo values; `null` unless both are geo.
fn predicate<S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'_, S>,
    call: &Call<'_, '_>,
    test: fn(&Geometry<f64>, &Geometry<f64>) -> bool,
) -> Result<Value, Error> {
    Ok(geometries(ev, call, |a, b| Value::Bool(test(a, b)))?.unwrap_or(Value::Null))
}

/// Both arguments as geometries, in order (spec §14 evaluates both before
/// checking either), the prepared ones without evaluating; `f` applied when
/// both are geo values. `f` is `O(n·m)` in their vertices (`contains`,
/// `intersects`, `distance`) and cannot be interrupted, so its pairs are
/// charged as steps before it runs (SEC-15).
fn geometries<S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'_, S>,
    call: &Call<'_, '_>,
    f: impl FnOnce(&Geometry<f64>, &Geometry<f64>) -> Value,
) -> Result<Option<Value>, Error> {
    let [first, second] = call.args::<2>()?;
    let prepared = call.prepared.map(|Prepared::Geo(GeoArgs(args))| args);
    let mut owned = [None, None];
    for (index, node) in [first, second].into_iter().enumerate() {
        let is_prepared = prepared
            .and_then(|args| args.get(index))
            .is_some_and(|arg| matches!(arg, Arg::Constant(_)));
        if !is_prepared && let Some(slot) = owned.get_mut(index) {
            let value = ev.eval(node, call.scope)?;
            ev.visit(geometry_nodes(&value))?;
            *slot = to_geometry(&value);
        }
    }
    let pick = |index: usize| -> Option<&Geometry<f64>> {
        match prepared.and_then(|args| args.get(index)) {
            Some(Arg::Constant(geometry)) => geometry.as_ref(),
            Some(Arg::Dynamic) | None => owned.get(index).and_then(Option::as_ref),
        }
    };
    let Some((first, second)) = pick(0).zip(pick(1)) else {
        return Ok(None);
    };
    let (n, m) = (first.coords_count(), second.coords_count());
    ev.visit(n.saturating_mul(m).max(n.saturating_add(m)))?;
    Ok(Some(f(first, second)))
}

/// Values converting `value` to a geometry may walk and copy: all of an
/// object (an upper bound), none of anything else, which is not geo.
fn geometry_nodes(value: &Value) -> usize {
    match value {
        Value::Object(_) => Shape::of(value).nodes,
        _ => 0,
    }
}

/// Evaluates both arguments in order (spec §14 evaluates both before
/// checking either) and maps each through `read`.
fn pair<S: DocumentSource + ?Sized, T>(
    ev: &mut Evaluator<'_, S>,
    call: &Call<'_, '_>,
    read: fn(&Value) -> Option<T>,
) -> Result<(Option<T>, Option<T>), Error> {
    let [first, second] = call.args::<2>()?;
    let first = read(&ev.eval(first, call.scope)?);
    let second = read(&ev.eval(second, call.scope)?);
    Ok((first, second))
}

#[cfg(test)]
mod tests {
    use crate::ParseOptions;
    use crate::ir::NodeKind;
    use crate::lower::expr::lowerer::lower_default as lower;
    use crate::syntax;

    fn folded(query: &str) -> bool {
        let program = syntax::testing::parse(query).unwrap_or_else(|e| panic!("{query}: {e}"));
        let ir =
            lower(&program, &ParseOptions::default()).unwrap_or_else(|e| panic!("{query}: {e}"));
        matches!(ir.root.kind, NodeKind::Const(_))
    }

    #[test]
    fn constant_geo_calls_are_computed_once_at_lower_time() {
        assert!(folded("geo({'lat': 1, 'lng': 2})"));
        assert!(folded("geo::latLng(1, 2)"));
        assert!(folded(
            "geo::contains(geo::latLng(1, 2), {'lat': 1, 'lng': 2})"
        ));
        assert!(folded(
            "geo::distance({'lat': 1, 'lng': 2}, geo::latLng(3, 4))"
        ));
        assert!(!folded("geo::intersects(@, {'lat': 1, 'lng': 2})"));
    }
}
