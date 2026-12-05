//! Which `meta` values an upload asks for.
//!
//! [`MetadataWants`] is a bit set over [`MetaField`], the values of Sanity's
//! `meta=` upload parameter. Dimensions, `hasAlpha` and `isOpaque` are always
//! computed; everything else is opt-in. `exif`, `image` and `location` are
//! never extracted unless asked for: location is private data. The fields
//! themselves are core's ([`MetaField`]), shared with the wire parser.

pub use liberty_core::MetaField;

// `MetadataWants` holds one bit per field in a `u8` (`1 << field as u8`).
const _: () = assert!(MetaField::NAMED.len() <= u8::BITS as usize);

/// The set of optional fields to compute.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct MetadataWants {
    bits: u8,
}

impl MetadataWants {
    /// No optional fields.
    pub const NONE: Self = Self { bits: 0 };

    /// `self` plus `field`.
    #[must_use]
    pub const fn with(self, field: MetaField) -> Self {
        Self {
            bits: self.bits | 1 << field as u8,
        }
    }

    /// Whether `field` is wanted.
    pub const fn contains(self, field: MetaField) -> bool {
        self.bits & (1 << field as u8) != 0
    }

    /// Whether any of the three EXIF-derived fields is wanted.
    pub const fn wants_exif_block(self) -> bool {
        self.contains(MetaField::Exif)
            || self.contains(MetaField::Location)
            || self.contains(MetaField::Image)
    }
}

impl Default for MetadataWants {
    /// The default `meta` set (plan Q8, WP §8.2): `palette`, `lqip`,
    /// `blurhash` and `thumbhash`. EXIF, `image` and location are opt-in.
    fn default() -> Self {
        Self::NONE
            .with(MetaField::Lqip)
            .with(MetaField::BlurHash)
            .with(MetaField::ThumbHash)
            .with(MetaField::Palette)
    }
}
