//! The geo extension (M1b Task 4) through the public API, written from
//! spec §14 "Geography Extension".

use liberty_groq::parse;
use serde_json::{Value as Json, json};

use crate::harness::eval;

const SQUARE: &str =
    r#"{"type": "Polygon", "coordinates": [[[0, 0], [4, 0], [4, 4], [0, 4], [0, 0]]]}"#;

#[test]
fn geo_normalises_points_and_geojson() {
    let point = json!({"type": "Point", "coordinates": [5.5, 52.25]});
    assert_eq!(eval(r#"geo({"lat": 52.25, "lng": 5.5})"#), point);
    assert_eq!(eval(r#"geo({"lat": 52.25, "lon": 5.5, "alt": 3})"#), point);
    assert_eq!(eval(r#"geo(geo({"lat": 52.25, "lng": 5.5}))"#), point);
    assert_eq!(
        eval(r#"geo({"type": "Point", "coordinates": [5.5, 52.25], "name": "x"})"#),
        point
    );
    assert_eq!(
        eval(&format!("geo({SQUARE})")),
        json!({"type": "Polygon", "coordinates": [[[0, 0], [4, 0], [4, 4], [0, 4], [0, 0]]]})
    );
    assert_eq!(
        eval(r#"geo({"type": "MultiLineString", "coordinates": [[[1, 2], [3, 4]]]})"#),
        json!({"type": "MultiLineString", "coordinates": [[[1, 2], [3, 4]]]})
    );
}

#[test]
fn geo_is_null_for_everything_else() {
    for query in [
        "geo(null)",
        "geo(1)",
        "geo('Point')",
        "geo({})",
        r#"geo([{"lat": 1, "lng": 2}])"#,
        r#"geo({"lat": 1, "lng": 2, "lon": 2})"#,
        r#"geo({"type": "Feature", "geometry": {"type": "Point", "coordinates": [1, 2]}})"#,
        r#"geo({"type": "Point", "coordinates": [1]})"#,
        r#"geo({"type": "Polygon", "coordinates": [[[0, 0], [1, 0]]]})"#,
        r#"geo({"type": "Polygon", "coordinates": [[[0, 0], [2, 2], [2, 0], [0, 2], [0, 0]]]})"#,
    ] {
        assert_eq!(eval(query), Json::Null, "{query}");
    }
}

#[test]
fn lat_lng_builds_points_in_range() {
    assert_eq!(
        eval("geo::latLng(52.25, 5.5)"),
        json!({"type": "Point", "coordinates": [5.5, 52.25]})
    );
    assert_eq!(eval("geo::latLng(null, 5.5)"), Json::Null);
    assert_eq!(eval("geo::latLng(52.25, '5.5')"), Json::Null);
    assert_eq!(eval("geo::latLng(90.5, 0)"), Json::Null);
    assert_eq!(eval("geo::latLng(0, -180.5)"), Json::Null);
}

#[test]
fn contains_and_intersects_are_planar_predicates() {
    let inside = r#"{"lat": 1, "lng": 1}"#;
    let outside = r#"{"lat": 1, "lng": 9}"#;
    let crossing = r#"{"type": "LineString", "coordinates": [[2, 2], [8, 2]]}"#;
    assert_eq!(
        eval(&format!("geo::contains({SQUARE}, {inside})")),
        json!(true)
    );
    assert_eq!(
        eval(&format!("geo::contains({SQUARE}, {outside})")),
        json!(false)
    );
    assert_eq!(
        eval(&format!("geo::contains({SQUARE}, {crossing})")),
        json!(false)
    );
    assert_eq!(
        eval(&format!("geo::intersects({SQUARE}, {crossing})")),
        json!(true)
    );
    assert_eq!(
        eval(&format!("geo::intersects({crossing}, {SQUARE})")),
        json!(true)
    );
    assert_eq!(
        eval(&format!("geo::intersects({SQUARE}, {outside})")),
        json!(false)
    );
    assert_eq!(
        eval(&format!("geo::contains(geo({SQUARE}), geo({inside}))")),
        json!(true)
    );
    assert_eq!(eval(&format!("geo::contains({SQUARE}, 'x')")), Json::Null);
    assert_eq!(
        eval(&format!("geo::intersects(null, {SQUARE})")),
        Json::Null
    );
}

#[test]
fn multipolygons_contain_what_any_member_contains() {
    let pair = r#"{"type": "MultiPolygon", "coordinates": [
        [[[0, 0], [1, 0], [1, 1], [0, 1], [0, 0]]],
        [[[5, 5], [6, 5], [6, 6], [5, 6], [5, 5]]]
    ]}"#;
    assert_eq!(
        eval(&format!(
            r#"geo::contains({pair}, {{"lat": 5.5, "lng": 5.5}})"#
        )),
        json!(true)
    );
    assert_eq!(
        eval(&format!(r#"geo::contains({pair}, {{"lat": 3, "lng": 3}})"#)),
        json!(false)
    );
}

#[test]
fn distance_is_metres_between_points_only() {
    let amsterdam = r#"{"lat": 52.37, "lng": 4.89}"#;
    let utrecht = r#"{"type": "Point", "coordinates": [5.12, 52.09]}"#;
    let metres = eval(&format!("geo::distance({amsterdam}, {utrecht})"));
    let metres = metres
        .as_f64()
        .unwrap_or_else(|| panic!("not a number: {metres}"));
    assert!((34_000.0..36_000.0).contains(&metres), "{metres}");
    assert_eq!(
        eval(&format!(
            "geo::distance({amsterdam}, {utrecht}) == geo::distance({utrecht}, {amsterdam})"
        )),
        json!(true)
    );
    assert_eq!(
        eval(&format!("geo::distance({amsterdam}, {amsterdam})")),
        json!(0)
    );
    assert_eq!(
        eval(&format!("geo::distance({amsterdam}, {SQUARE})")),
        Json::Null
    );
    assert_eq!(
        eval(&format!("geo::distance({amsterdam}, null)")),
        Json::Null
    );
}

#[test]
fn geo_functions_check_their_arity() {
    for query in [
        "geo()",
        "geo::latLng(1)",
        "geo::contains({})",
        "geo::distance(1, 2, 3)",
    ] {
        assert!(parse(query).is_err(), "{query}");
    }
}
