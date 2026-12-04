//! `geo::intersects()` (spec §14): planar intersection.
//!
//! "A geo value intersects with another if it shares any geometric points
//! with the second value" — the OGC DE-9IM *intersects* predicate, as the
//! `geo` crate implements it (`geo::Intersects`): touching boundaries count.
//!
//! unverified: planar on raw lon/lat, orientation ignored; the hosted service
//! is probably spherical, and an antimeridian-crossing polygon must be split
//! (RFC 7946 §3.1.9). See `contains.rs`.
//!
//! Complexity: `O(n·m)` worst case for `n` and `m` vertices (pairwise
//! segment tests; `geo` prunes with bounding boxes).

use geo::{Geometry, Intersects};

/// Whether `a` and `b` share at least one point.
pub(crate) fn intersects(a: &Geometry<f64>, b: &Geometry<f64>) -> bool {
    a.intersects(b)
}

#[cfg(test)]
mod tests {
    use super::intersects;
    use geo::{Geometry, LineString, Point, coord, polygon};

    #[test]
    fn shared_points_intersect_disjoint_ones_do_not() {
        let area = Geometry::Polygon(polygon![
            (x: 0.0, y: 0.0), (x: 1.0, y: 0.0), (x: 1.0, y: 1.0), (x: 0.0, y: 1.0)
        ]);
        let crossing = LineString::new(vec![coord! {x: -1.0, y: 0.5}, coord! {x: 2.0, y: 0.5}]);
        let outside = LineString::new(vec![coord! {x: 2.0, y: 0.0}, coord! {x: 3.0, y: 1.0}]);
        assert!(intersects(&area, &Geometry::LineString(crossing)));
        assert!(!intersects(&area, &Geometry::LineString(outside)));
        // Boundary contact counts, and the predicate is symmetric.
        let corner = Geometry::Point(Point::new(1.0, 1.0));
        assert!(intersects(&area, &corner));
        assert!(intersects(&corner, &area));
    }
}
