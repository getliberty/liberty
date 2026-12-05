//! Typed image transform parameters.
//!
//! [`TransformParams::parse`] decodes the query with `form_urlencoded` and
//! applies a [`CompatPolicy`](crate::compat::CompatPolicy): lenient by
//! default, strict on request. Unknown parameters are always ignored.
//!
//! ## Modules
//!
//! - `syntax`: how a query string is read and written: the `image_params!`
//!   parse table, the canonical query, numbers ([`Decimal`]), enumerated
//!   values ([`Fit`], [`Crop`], …) and [`ParamError`].
//! - `value`: what the parameters mean: [`TransformParams`], [`Rgba`] and
//!   [`Rect`].
//!
//! [`CdnPath`] (`/images/<projectId>/<dataset>/<hash>-<w>x<h>.<ext>[/<vanity>]`
//! and `/files/…`) is core's, the one home of the path syntax, re-exported
//! here where the transform parameters live; its asset id's
//! [`AssetKind`](liberty_core::AssetKind) holds an image's dimensions.
//! Media Library (`/media-libraries/<id>/images/…`)
//! and Canvas (`/images/canvases/<id>/…`) paths are not paths of a project's
//! dataset; they are refused as malformed.

mod syntax;
mod value;

pub use liberty_core::CdnPath;
pub use syntax::{
    ColorSpace, Crop, Decimal, Fit, Flip, HorizontalEdge, ParamError, Rotation, VerticalEdge,
};
pub use value::{Download, Rect, Rgba, TransformParams};
