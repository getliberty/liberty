//! Upload-time image metadata, shaped after `sanity.imageMetadata`:
//! dimensions, `hasAlpha`/`isOpaque`, `lqip`, `blurHash`, `thumbHash` and `palette`.

mod exif;
mod extract;
mod location;
mod palette;
mod preview;
mod svg_size;
mod swatch;
mod wants;

pub use exif::{ExifDateTime, ExifError, ExifIssue, ExifTags, ExifValue};
pub use extract::{Dimensions, ImageMetadata, decode_cost, extract};
pub use location::{GeoPoint, GpsAxis, GpsError};
pub use palette::{Palette, palette};
pub use preview::{blur_hash, lqip, thumb_hash};
pub use svg_size::{SVG_SIZE_PREFIX_BYTES, SvgSize, SvgSizeError, svg_size};
pub use swatch::Swatch;
pub use wants::{MetaField, MetadataWants};
