//! The optional metadata fields of an image upload: the values of Sanity's
//! `meta=` upload parameter. Wire parses the
//! parameter into [`MetaField`]s through [`MetaField::NAMED`], and image
//! extracts what they ask for; this file is the one list of them.

/// One optional metadata field.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MetaField {
    /// `location`: the GPS position as a `geopoint`.
    Location,
    /// `exif`: the EXIF IFD tags.
    Exif,
    /// `image`: the EXIF image (IFD0) tags.
    Image,
    /// `palette`.
    Palette,
    /// `lqip`.
    Lqip,
    /// `blurhash`.
    BlurHash,
    /// `thumbhash`.
    ThumbHash,
}

impl MetaField {
    /// Every field with its `meta=` spelling.
    pub const NAMED: [(&'static str, Self); 7] = [
        ("location", Self::Location),
        ("exif", Self::Exif),
        ("image", Self::Image),
        ("palette", Self::Palette),
        ("lqip", Self::Lqip),
        ("blurhash", Self::BlurHash),
        ("thumbhash", Self::ThumbHash),
    ];
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The position of `field` in [`MetaField::NAMED`]. The match is
    /// exhaustive, so a new field fails to compile until it is named.
    fn position(field: MetaField) -> usize {
        match field {
            MetaField::Location => 0,
            MetaField::Exif => 1,
            MetaField::Image => 2,
            MetaField::Palette => 3,
            MetaField::Lqip => 4,
            MetaField::BlurHash => 5,
            MetaField::ThumbHash => 6,
        }
    }

    #[test]
    fn named_lists_every_field_once() {
        for (index, (_, field)) in MetaField::NAMED.into_iter().enumerate() {
            assert_eq!(position(field), index, "{field:?}");
        }
    }
}
