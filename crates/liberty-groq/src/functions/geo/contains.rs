//! `geo::contains()` (spec §14): planar containment.
//!
//! "A geo value is considered contained if all its points are within the
//! boundaries of the first geo value. For `MultiPolygon`, it's sufficient
//! that only one of the polygons contains" it. Everything else is the OGC
//! DE-9IM *contains* predicate of the `geo` crate (`geo::Contains`): no
//! point of the second lies in the exterior of the first, and at least one
//! interior point is shared — so a point on a polygon's boundary is not
//! contained.
//!
//! unverified: these predicates are planar on raw lon/lat, as the spec says.
//! The hosted service is probably spherical (S2-style validation), so long
//! edges follow the straight lon/lat line, not the great circle, and a
//! polygon crossing the antimeridian must be split (RFC 7946 §3.1.9) to
//! behave. Ring orientation is ignored (RFC 7946 §3.1.6: readers SHOULD NOT
//! reject either winding).
//!
//! Complexity: `O(n·m)` worst case for `n` and `m` vertices (point-in-ring
//! is `O(n)`; line and area pairs go through the `geo` relate graph). A
//! `MultiPolygon` tests its `k` members one after another, `O(k·n)`, with no
//! bounding-box prefilter per member.

use geo::{Contains, Geometry};

/// Whether `container` contains `item`.
pub(crate) fn contains(container: &Geometry<f64>, item: &Geometry<f64>) -> bool {
    match container {
        Geometry::MultiPolygon(polygons) => polygons.iter().any(|polygon| polygon.contains(item)),
        Geometry::Point(_)
        | Geometry::Line(_)
        | Geometry::LineString(_)
        | Geometry::Polygon(_)
        | Geometry::MultiPoint(_)
        | Geometry::MultiLineString(_)
        | Geometry::GeometryCollection(_)
        | Geometry::Rect(_)
        | Geometry::Triangle(_) => container.contains(item),
    }
}

#[cfg(test)]
mod tests {
    use super::contains;
    use geo::{Geometry, LineString, MultiPolygon, Point, Polygon, coord, polygon};

    fn square(x: f64) -> Polygon<f64> {
        polygon![(x: x, y: 0.0), (x: x + 1.0, y: 0.0), (x: x + 1.0, y: 1.0), (x: x, y: 1.0)]
    }

    #[test]
    fn polygons_contain_interior_points_and_lines_only() {
        let area = Geometry::Polygon(square(0.0));
        assert!(contains(&area, &Geometry::Point(Point::new(0.5, 0.5))));
        assert!(!contains(&area, &Geometry::Point(Point::new(1.5, 0.5))));
        // On the boundary: not contained (DE-9IM).
        assert!(!contains(&area, &Geometry::Point(Point::new(1.0, 0.5))));
        let inside = LineString::new(vec![coord! {x: 0.2, y: 0.2}, coord! {x: 0.8, y: 0.8}]);
        let leaving = LineString::new(vec![coord! {x: 0.2, y: 0.2}, coord! {x: 1.8, y: 0.8}]);
        assert!(contains(&area, &Geometry::LineString(inside)));
        assert!(!contains(&area, &Geometry::LineString(leaving)));
    }

    #[test]
    fn a_multipolygon_contains_what_one_member_contains() {
        let pair = Geometry::MultiPolygon(MultiPolygon(vec![square(0.0), square(2.0)]));
        assert!(contains(&pair, &Geometry::Point(Point::new(2.5, 0.5))));
        assert!(!contains(&pair, &Geometry::Point(Point::new(1.5, 0.5))));
        // Spanning two members is not contained by any one of them.
        let across = LineString::new(vec![coord! {x: 0.5, y: 0.5}, coord! {x: 2.5, y: 0.5}]);
        assert!(!contains(&pair, &Geometry::LineString(across)));
    }
}
