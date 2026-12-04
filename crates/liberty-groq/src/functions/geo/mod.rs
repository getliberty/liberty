//! The `geo::` namespace and global `geo()` (spec §14 "Geography
//! Extension"): geo values are normalised `GeoJSON` objects (`coerce`);
//! `contains`/`intersects` are planar (`geo` crate), `distance` is
//! haversine on the WGS 84 equatorial radius.

mod coerce;
mod contains;
mod distance;
mod func;
mod intersects;

pub(crate) use func::{GeoArgs, GeoFunc, GeoLib, prepare};
