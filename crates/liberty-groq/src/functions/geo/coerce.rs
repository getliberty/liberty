//! Coercion between GROQ values and geometries: the spec's "geo type"
//! (spec §14 "Geography Extension" / "geo type").
//!
//! A geo value is not a [`Value`] variant: it is the normalised `GeoJSON`
//! object `{"type", "coordinates"}` (`{"type", "geometries"}` for a
//! `GeometryCollection`). [`to_geometry`] accepts
//!
//! 1. a geographic point: an object with a numeric `lat` and exactly one of
//!    `lng` / `lon` (spec rule 1, "but not both"), and
//! 2. a `GeoJSON` geometry object (RFC 7946 §3.1): `Point`, `MultiPoint`,
//!    `LineString`, `MultiLineString`, `Polygon`, `MultiPolygon`,
//!    `GeometryCollection`.
//!
//! Everything else — `Feature`, `FeatureCollection`, arrays of geo values,
//! malformed or invalid geometries — is not a geo value (`None`; the
//! functions return `null`, a GROQ type error). Extra keys are ignored and
//! dropped by [`to_value`].
//!
//! Complexity: `O(n log n)` in the number of positions (the ring
//! self-intersection sweep dominates); everything else is one linear pass.

use geo::{
    Coord, Geometry, GeometryCollection, LineString, MultiLineString, MultiPoint, MultiPolygon,
    Point, Polygon, Validation,
};

use liberty_core::GroqGrammar;

use crate::value::{Key, Object, Value};

/// The geometry `value` denotes, or `None` when it is not a geo value.
pub(crate) fn to_geometry(value: &Value) -> Option<Geometry<f64>> {
    let object = value.as_object()?;
    // Spec §14 lists the lat/lng rule first, so an object with a `lat` key
    // is read as a point only.
    if object.contains_key("lat") {
        return lat_lng(object).map(Geometry::Point);
    }
    geojson(object, 0)
}

/// The point at `lat`, `lng` (degrees), or `None` outside -90..=90 and
/// -180..=180 (spec §14 `geo_latLng`). `GeoJSON` order: `x` is the longitude.
pub(crate) fn lat_lng_point(lat: f64, lng: f64) -> Option<Point<f64>> {
    ((-90.0..=90.0).contains(&lat) && (-180.0..=180.0).contains(&lng)).then(|| Point::new(lng, lat))
}

/// The normalised `GeoJSON` object for `geometry`. Inverse of
/// [`to_geometry`] on the geometries it produces.
pub(crate) fn to_value(geometry: &Geometry<f64>) -> Value {
    match geometry {
        Geometry::Point(point) => typed("Point", position(point.0)),
        Geometry::MultiPoint(points) => typed(
            "MultiPoint",
            Value::array(points.iter().map(|p| position(p.0)).collect::<Vec<_>>()),
        ),
        Geometry::Line(line) => typed("LineString", path(&LineString::from(*line))),
        Geometry::LineString(line) => typed("LineString", path(line)),
        Geometry::MultiLineString(lines) => typed(
            "MultiLineString",
            Value::array(lines.iter().map(path).collect::<Vec<_>>()),
        ),
        Geometry::Polygon(polygon) => typed("Polygon", rings(polygon)),
        Geometry::MultiPolygon(polygons) => typed(
            "MultiPolygon",
            Value::array(polygons.iter().map(rings).collect::<Vec<_>>()),
        ),
        Geometry::Rect(rect) => typed("Polygon", rings(&rect.to_polygon())),
        Geometry::Triangle(triangle) => typed("Polygon", rings(&triangle.to_polygon())),
        Geometry::GeometryCollection(collection) => {
            let members = collection.iter().map(to_value).collect::<Vec<_>>();
            let mut object = Object::with_capacity(2);
            object.insert(Key::from("type"), Value::from("GeometryCollection"));
            object.insert(Key::from("geometries"), Value::array(members));
            Value::object(object)
        }
    }
}

/// `{lat, lng}` or `{lat, lon}`: both numbers, never both `lng` and `lon`.
///
/// unverified: the spec states the range rule for `geo::latLng()` only; we
/// apply it to point objects too, since they denote the same point.
fn lat_lng(object: &Object) -> Option<Point<f64>> {
    let lat = object.get("lat")?.as_number()?;
    let lng = match (object.get("lng"), object.get("lon")) {
        (Some(lng), None) | (None, Some(lng)) => lng.as_number()?,
        (Some(_), Some(_)) | (None, None) => return None,
    };
    lat_lng_point(lat, lng)
}

/// A `GeoJSON` geometry object (RFC 7946 §3.1).
fn geojson(object: &Object, depth: u32) -> Option<Geometry<f64>> {
    let kind = object.get("type")?.as_str()?;
    if kind == "GeometryCollection" {
        if depth >= GroqGrammar::MAX_GEO_COLLECTION_DEPTH {
            return None;
        }
        let members = object.get("geometries")?.as_array()?;
        return members
            .iter()
            .map(|member| geojson(member.as_object()?, depth + 1))
            .collect::<Option<Vec<_>>>()
            .map(|members| Geometry::GeometryCollection(GeometryCollection(members)));
    }
    let coordinates = object.get("coordinates")?;
    match kind {
        "Point" => coord(coordinates).map(|c| Geometry::Point(Point(c))),
        "MultiPoint" => list(coordinates, coord).map(|coords| {
            Geometry::MultiPoint(MultiPoint(coords.into_iter().map(Point).collect()))
        }),
        "LineString" => line_string(coordinates).map(Geometry::LineString),
        "MultiLineString" => list(coordinates, line_string)
            .map(|lines| Geometry::MultiLineString(MultiLineString(lines))),
        "Polygon" => polygon(coordinates).map(Geometry::Polygon),
        "MultiPolygon" => list(coordinates, polygon)
            .map(|polygons| Geometry::MultiPolygon(MultiPolygon(polygons))),
        _ => None,
    }
}

/// Every element of the array `value` through `item`; `None` if `value` is
/// not an array or any element fails.
fn list<T>(value: &Value, item: fn(&Value) -> Option<T>) -> Option<Vec<T>> {
    value.as_array()?.iter().map(item).collect()
}

/// A position: `[longitude, latitude]` or `[longitude, latitude, altitude]`
/// (RFC 7946 §3.1.1), with the same ranges as `{lat, lng}` points.
///
/// unverified: an altitude is accepted and dropped (geometry is planar 2D),
/// and positions outside -180..=180 / -90..=90 are rejected as for
/// `{lat, lng}` objects (the spec states the range for `geo::latLng()` only).
fn coord(value: &Value) -> Option<Coord<f64>> {
    match value.as_array()? {
        [x, y] | [x, y, _] => {
            let point = lat_lng_point(y.as_number()?, x.as_number()?)?;
            Some(point.0)
        }
        _ => None,
    }
}

/// Two or more positions (RFC 7946 §3.1.4).
fn line_string(value: &Value) -> Option<LineString<f64>> {
    let coords = list(value, coord)?;
    (coords.len() >= 2).then_some(LineString(coords))
}

/// A linear ring (RFC 7946 §3.1.6): four or more positions, closed (the
/// last equals the first), and — unverified — no vertex repeated
/// back-to-back: a zero-length edge makes the ring invalid, as in
/// spherical-loop validators (S2 rejects duplicate vertices). `geo`'s
/// validation tolerates repeated points, so this rule is checked here.
fn ring(value: &Value) -> Option<LineString<f64>> {
    let coords = list(value, coord)?;
    let closed = coords.len() >= 4 && coords.first() == coords.last();
    let repeats = coords.windows(2).any(|pair| pair[0] == pair[1]);
    (closed && !repeats).then_some(LineString(coords))
}

/// A polygon: an exterior ring then holes, valid by OGC rules (no
/// self-intersection, holes inside the shell; `geo::Validation`).
fn polygon(value: &Value) -> Option<Polygon<f64>> {
    let mut rings = list(value, ring)?.into_iter();
    let exterior = rings.next()?;
    let polygon = Polygon::new(exterior, rings.collect());
    polygon.is_valid().then_some(polygon)
}

fn typed(kind: &str, coordinates: Value) -> Value {
    let mut object = Object::with_capacity(2);
    object.insert(Key::from("type"), Value::from(kind));
    object.insert(Key::from("coordinates"), coordinates);
    Value::object(object)
}

fn position(coord: Coord<f64>) -> Value {
    Value::array(vec![Value::number(coord.x), Value::number(coord.y)])
}

fn path(line: &LineString<f64>) -> Value {
    Value::array(line.coords().map(|c| position(*c)).collect::<Vec<_>>())
}

fn rings(polygon: &Polygon<f64>) -> Value {
    let rings = std::iter::once(polygon.exterior())
        .chain(polygon.interiors())
        .map(path)
        .collect::<Vec<_>>();
    Value::array(rings)
}

#[cfg(test)]
mod tests {
    use super::{to_geometry, to_value};
    use crate::value::Value;
    use serde_json::{Value as Json, json};

    fn normalise(input: Json) -> Option<Json> {
        to_geometry(&Value::from(input)).map(|g| to_value(&g).to_json())
    }

    #[test]
    fn points_from_lat_lng_and_geojson() {
        let point = json!({"type": "Point", "coordinates": [10.5, 59.5]});
        assert_eq!(
            normalise(json!({"lat": 59.5, "lng": 10.5})),
            Some(point.clone())
        );
        assert_eq!(
            normalise(json!({"lat": 59.5, "lon": 10.5, "x": 1})),
            Some(point.clone())
        );
        assert_eq!(
            normalise(json!({"type": "Point", "coordinates": [10.5, 59.5], "k": 1})),
            Some(point)
        );
        assert_eq!(
            normalise(json!({"lat": 59.5, "lng": 10.5, "lon": 10.5})),
            None
        );
        assert_eq!(normalise(json!({"lat": 59.5})), None);
        assert_eq!(normalise(json!({"lng": 10.5})), None);
        assert_eq!(normalise(json!({"lat": 91, "lng": 0})), None);
        assert_eq!(normalise(json!({"lat": "1", "lng": 0})), None);
    }

    #[test]
    fn rejects_malformed_positions_and_unsupported_kinds() {
        for kind in [
            "Point",
            "MultiPoint",
            "LineString",
            "MultiLineString",
            "Polygon",
        ] {
            assert_eq!(normalise(json!({"type": kind, "coordinates": [100]})), None);
        }
        assert_eq!(
            normalise(json!({"type": "LineString", "coordinates": [10, 10]})),
            None
        );
        assert_eq!(
            normalise(json!({"type": "LineString", "coordinates": [[1, 1]]})),
            None
        );
        assert_eq!(
            normalise(json!({"type": "Feature", "geometry": null})),
            None
        );
        assert_eq!(normalise(json!([{"lat": 1, "lng": 2}])), None);
        assert_eq!(normalise(json!({})), None);
    }

    #[test]
    fn positions_are_range_checked_like_lat_lng() {
        for position in [
            json!([500, 20]),
            json!([-180.5, 0]),
            json!([0, 90.5]),
            json!([0, -91, 5]),
        ] {
            assert_eq!(
                normalise(json!({"type": "Point", "coordinates": position})),
                None
            );
        }
        let edge = json!({"type": "Point", "coordinates": [-180, 90]});
        assert_eq!(normalise(edge.clone()), Some(edge));
        assert_eq!(
            normalise(json!({"type": "LineString", "coordinates": [[0, 0], [181, 0]]})),
            None
        );
    }

    /// unverified: the spec does not say whether an empty multi-geometry is a
    /// geo value; RFC 7946 §3.1 allows empty `coordinates` / `geometries`, so
    /// they are accepted, and they contain and intersect nothing.
    #[test]
    fn empty_multi_geometries_are_geo_values_that_match_nothing() {
        use crate::functions::geo::{contains::contains, intersects::intersects};
        let square =
            json!({"type": "Polygon", "coordinates": [[[0, 0], [2, 0], [2, 2], [0, 2], [0, 0]]]});
        let inside = to_geometry(&Value::from(
            json!({"type": "Point", "coordinates": [1, 1]}),
        ));
        let area = to_geometry(&Value::from(square));
        for empty in [
            json!({"type": "MultiPoint", "coordinates": []}),
            json!({"type": "MultiPolygon", "coordinates": []}),
            json!({"type": "GeometryCollection", "geometries": []}),
        ] {
            assert_eq!(normalise(empty.clone()), Some(empty.clone()));
            let empty = to_geometry(&Value::from(empty));
            let (Some(empty), Some(inside), Some(area)) = (empty, inside.as_ref(), area.as_ref())
            else {
                panic!("fixtures are geo values");
            };
            assert!(!contains(&empty, inside));
            assert!(!contains(area, &empty));
            assert!(!intersects(&empty, inside));
            assert!(!intersects(&empty, area));
        }
    }

    #[test]
    fn polygons_must_be_valid_rings() {
        let square = json!([[[0, 0], [1, 0], [1, 1], [0, 1], [0, 0]]]);
        assert_eq!(
            normalise(json!({"type": "Polygon", "coordinates": square})),
            Some(json!({"type": "Polygon", "coordinates": square}))
        );
        let too_short = json!([[[0, 0], [1, 0], [0, 0]]]);
        let open = json!([[[0, 0], [1, 0], [1, 1], [0, 1]]]);
        let repeated = json!([[[0, 0], [1, 0], [1, 0], [1, 1], [0, 0]]]);
        let bowtie = json!([[[0, 0], [1, 1], [1, 0], [0, 1], [0, 0]]]);
        for rings in [too_short, open, repeated, bowtie, json!([])] {
            assert_eq!(
                normalise(json!({"type": "Polygon", "coordinates": rings})),
                None
            );
        }
    }

    #[test]
    fn geometry_collections_nest_and_fail_as_a_whole() {
        let point = json!({"type": "Point", "coordinates": [1, 2]});
        let collection = json!({"type": "GeometryCollection", "geometries": [point]});
        assert_eq!(normalise(collection.clone()), Some(collection));
        let broken = json!({"type": "GeometryCollection", "geometries": [
            point, {"type": "Point", "coordinates": [1]}
        ]});
        assert_eq!(normalise(broken), None);
        let mut deep = json!({"type": "Point", "coordinates": [1, 2]});
        for _ in 0..40 {
            deep = json!({"type": "GeometryCollection", "geometries": [deep]});
        }
        assert_eq!(normalise(deep), None);
    }
}
