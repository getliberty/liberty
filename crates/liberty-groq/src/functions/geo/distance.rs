//! `geo::distance()` (spec §14): the distance in metres between two points.
//!
//! The spec leaves the algorithm implementation-defined ("for example, the
//! Haversine formula"); the hosted Content Lake's results are the reference,
//! and the conformance suite compares them bit for bit. Derivation:
//!
//! - The haversine central angle between (59.913889° N, 10.752222° E) and
//!   (59.329444° N, 18.068611° E) is `c = 0.06534208560936391` rad. The
//!   hosted result for that pair is `416760.7738822515` m, so the radius is
//!   `416760.7738822515 / c = 6378137.0` — the WGS 84 semi-major axis
//!   (equatorial radius), not a mean radius (6,371,008.8 m gives
//!   `416295.0024…`).
//! - With `R = 6_378_137.0`, the haversine below (`a = sin²(Δφ/2) +
//!   cos φ₁·cos φ₂·sin²(Δλ/2)`, `c = 2·asin(√a)`, `d = R·c`, angles via
//!   `to_radians` of the degree differences, in the same operation order as
//!   `geo::HaversineMeasure`) reproduces that value exactly (test below),
//!   and is symmetric bit for bit (`sin(-x) = -sin(x)`, products commute),
//!   so `distance(a, b) == distance(b, a)` holds as GROQ `==`.
//! - The transcendental functions come from the pure-Rust `libm` crate, not
//!   `f64::sin` and friends: those call the platform libm, which differs in
//!   the last bit on about 13% of random point pairs between macOS and
//!   other libms. `libm` gives the same bits on every platform.
//!
//! Complexity: `O(1)`.

use geo::Geometry;

/// The WGS 84 equatorial radius in metres (see module docs).
const EARTH_RADIUS: f64 = 6_378_137.0;

/// Haversine distance in metres on a sphere of [`EARTH_RADIUS`], platform
/// independent (see module docs). Points are `(lng, lat)` in degrees.
fn haversine(from: (f64, f64), to: (f64, f64)) -> f64 {
    let theta1 = from.1.to_radians();
    let theta2 = to.1.to_radians();
    let delta_theta = (to.1 - from.1).to_radians();
    let delta_lambda = (to.0 - from.0).to_radians();
    let half_theta = libm::sin(delta_theta / 2.0);
    let half_lambda = libm::sin(delta_lambda / 2.0);
    let a = half_theta * half_theta
        + libm::cos(theta1) * libm::cos(theta2) * (half_lambda * half_lambda);
    let c = 2.0 * libm::asin(libm::sqrt(a.min(1.0)));
    EARTH_RADIUS * c
}

/// The distance in metres between two points, or `None` when either is not
/// a point (spec §14: "must be point values").
pub(crate) fn distance(a: &Geometry<f64>, b: &Geometry<f64>) -> Option<f64> {
    match (a, b) {
        (Geometry::Point(a), Geometry::Point(b)) => Some(haversine((a.x(), a.y()), (b.x(), b.y()))),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::distance;
    use geo::{Geometry, Point, polygon};

    fn at(lat: f64, lng: f64) -> Geometry<f64> {
        Geometry::Point(Point::new(lng, lat))
    }

    #[test]
    fn reproduces_the_hosted_value_bit_for_bit() {
        let oslo = at(59.913_889, 10.752_222);
        let stockholm = at(59.329_444, 18.068_611);
        let metres = distance(&oslo, &stockholm);
        assert_eq!(
            metres.map(f64::to_bits),
            Some(416_760.773_882_251_5_f64.to_bits())
        );
        assert_eq!(distance(&stockholm, &oslo), metres);
        assert_eq!(distance(&oslo, &oslo), Some(0.0));
    }

    #[test]
    fn only_points_have_a_distance() {
        let area =
            Geometry::Polygon(polygon![(x: 0.0, y: 0.0), (x: 1.0, y: 0.0), (x: 0.0, y: 1.0)]);
        assert_eq!(distance(&area, &at(0.0, 0.0)), None);
        assert_eq!(distance(&at(0.0, 0.0), &area), None);
    }
}
