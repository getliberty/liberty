//! Resolution of [`TransformParams`](crate::params::TransformParams) and
//! source dimensions into a deterministic [`TransformPlan`].
//!
//! Planning is pure integer geometry: the same parameters and source size
//! always give the same plan, so plans are cheap to test and to use as cache
//! keys. Only `crop=entropy` defers the window position to execution time.
//!
//! Order of operations: `rect` on the (EXIF-oriented) source → `or` → `flip`
//! → crop window → resize → effects → canvas (`fill`, `fillmax`, `pad`).

mod anchor;
mod clamp;
mod error;
mod fit;
mod resolve;
mod target;
mod transform_plan;

pub use error::PlanError;
pub use resolve::plan;
pub use transform_plan::{
    ColorMode, CropWindow, Effects, PlanLimits, Point, Size, TransformPlan, WindowPosition,
};
