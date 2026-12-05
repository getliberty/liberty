//! EXIF of an upload (`kamadak-exif`), in the reference's two groups.
//!
//! The reference is the npm `exif-reader` 1.2.0 (the Sanity docs' "Image
//! metadata" page shows its output): `image` is IFD0, `exif` is the EXIF IFD,
//! GPS becomes `location` (see [`super::location`]). One parse of the
//! container yields every field; the groups are built from it, and only when
//! asked for.
//!
//! - Names: [`names`] (the reference's table; `ISO`, `ModifyDate`, ...). A tag
//!   it has no name for is keyed by its decimal number, as the reference does.
//! - Pointers stay as the reference has them: `ExifOffset` and `GPSInfo` in
//!   `image`, `InteropOffset` in `exif`. GPS and interoperability tags are in
//!   no group (the reference puts them in `gps` / `interop`).
//! - Values: [`value`] (typed dates, lists, `null`s, what is left out).
//! - Containers: only formats that can carry EXIF are read (JPEG, PNG, WebP,
//!   TIFF); the decision is made on the sniffed format, never on a library
//!   message. A GIF or SVG has no EXIF, which is not an error.
//!
//! Complexity: O(file bytes) for TIFF (the container is the EXIF block),
//! O(bytes up to the EXIF segment) for JPEG, PNG and WebP; `kamadak-exif`
//! bounds IFD count, rejects loops and checks every count against the block,
//! so memory is O(EXIF block). `MAX_VALUES` bounds only the output copy.

mod names;
mod pointers;
mod value;

use std::borrow::Cow;
use std::collections::HashMap;
use std::io::Cursor;

use exif::{Context, Exif, In, Reader, Tag};

use super::location::{self, GeoPoint, GpsError};
use super::wants::{MetaField, MetadataWants};
use crate::encode::SourceFormat;
use pointers::Tiff;
use value::{Converted, convert};
pub use value::{ExifDateTime, ExifValue};

/// Tags the reference reads as dates.
const DATE_TAGS: [u16; 3] = [0x0132, 0x9003, 0x9004];

/// The tags of one EXIF group, in file order.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ExifTags {
    entries: Vec<(Cow<'static, str>, ExifValue)>,
    omitted: usize,
}

impl ExifTags {
    /// The tags as `(name, value)`.
    pub fn iter(&self) -> impl ExactSizeIterator<Item = (&str, &ExifValue)> {
        self.entries
            .iter()
            .map(|(name, value)| (name.as_ref(), value))
    }

    /// The value of the tag called `name`.
    pub fn get(&self, name: &str) -> Option<&ExifValue> {
        self.entries
            .iter()
            .find_map(|(n, value)| (n == name).then_some(value))
    }

    /// Number of tags.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the group has no tags.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Tags left out of the group: binary values, non-ASCII text and tags
    /// with more than 1024 values (the reference keeps them).
    pub fn omitted(&self) -> usize {
        self.omitted
    }
}

/// Why the EXIF block of a file could not be read. The cause is `kamadak-exif`'s
/// error rendered as text: its type is neither `Clone` nor `Eq`, and callers
/// only report it.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ExifError {
    /// The container has an EXIF block that does not parse.
    #[error("the EXIF block is malformed: {0}")]
    Malformed(String),
}

/// A problem with the EXIF-derived fields that does not fail the upload: the
/// affected fields are absent and the cause is reported here.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ExifIssue {
    /// The EXIF block does not parse; `exif`, `image` and `location` are absent.
    #[error(transparent)]
    Unreadable(#[from] ExifError),
    /// The GPS block is present but invalid; `location` is absent.
    #[error(transparent)]
    Gps(#[from] GpsError),
}

/// The EXIF-derived fields an upload asked for.
#[derive(Debug, Default)]
pub(super) struct ExifFields {
    pub(super) exif: Option<ExifTags>,
    pub(super) image: Option<ExifTags>,
    pub(super) location: Option<GeoPoint>,
    pub(super) issue: Option<ExifIssue>,
}

/// Whether files of `format` can carry an EXIF block we read.
const fn can_carry_exif(format: SourceFormat) -> bool {
    matches!(
        format,
        SourceFormat::Jpeg | SourceFormat::Png | SourceFormat::Webp | SourceFormat::Tiff
    )
}

/// Reads the EXIF block once, and only when `wants` asks for something in it
/// and `format` can carry one. Privacy: without [`MetaField::Location`] no
/// GPS tag reaches any output (the container parse itself reads them).
pub(super) fn fields(bytes: &[u8], format: SourceFormat, wants: MetadataWants) -> ExifFields {
    if !wants.wants_exif_block() || !can_carry_exif(format) {
        return ExifFields::default();
    }
    let parsed = match ParsedExif::parse(bytes) {
        Ok(Some(parsed)) => parsed,
        Ok(None) => return ExifFields::default(),
        Err(e) => {
            return ExifFields {
                issue: Some(e.into()),
                ..ExifFields::default()
            };
        }
    };
    let mut out = ExifFields {
        exif: wants.contains(MetaField::Exif).then(|| parsed.exif()),
        image: wants.contains(MetaField::Image).then(|| parsed.image()),
        ..ExifFields::default()
    };
    if wants.contains(MetaField::Location) {
        match parsed.location() {
            Ok(location) => out.location = location,
            Err(e) => out.issue = Some(e.into()),
        }
    }
    out
}

/// The EXIF block of a file, parsed once.
pub(super) struct ParsedExif {
    parsed: Exif,
}

impl ParsedExif {
    /// Parses the EXIF block of `bytes`: `Ok(None)` when a supported container
    /// has none. Any other error is [`ExifError::Malformed`].
    pub(super) fn parse(bytes: &[u8]) -> Result<Option<Self>, ExifError> {
        match Reader::new().read_from_container(&mut Cursor::new(bytes)) {
            Ok(parsed) => Ok(Some(Self { parsed })),
            Err(exif::Error::NotFound(_)) => Ok(None),
            Err(other) => Err(ExifError::Malformed(other.to_string())),
        }
    }

    /// The EXIF IFD group (`metadata.exif`).
    pub(super) fn exif(&self) -> ExifTags {
        self.group(Context::Exif)
    }

    /// The IFD0 group (`metadata.image`).
    pub(super) fn image(&self) -> ExifTags {
        self.group(Context::Tiff)
    }

    /// The GPS position (`metadata.location`): `Ok(None)` without GPS tags.
    pub(super) fn location(&self) -> Result<Option<GeoPoint>, GpsError> {
        location::read(&self.parsed)
    }

    /// The primary-IFD fields of `context` plus the sub-IFD pointers the
    /// reference keeps in it; a repeated tag keeps its first position and its
    /// last value (an object key written twice).
    fn group(&self, context: Context) -> ExifTags {
        let mut tags = ExifTags::default();
        let mut index: HashMap<u16, usize> = HashMap::new();
        let mut put = |tags: &mut ExifTags, number: u16, value: ExifValue| {
            if let Some(&at) = index.get(&number) {
                tags.entries[at].1 = value;
                return;
            }
            index.insert(number, tags.entries.len());
            let name =
                names::name(number).map_or_else(|| Cow::Owned(number.to_string()), Cow::Borrowed);
            tags.entries.push((name, value));
        };
        for field in self.parsed.fields() {
            let tag: Tag = field.tag;
            if field.ifd_num != In::PRIMARY || tag.context() != context {
                continue;
            }
            let number = tag.number();
            match convert(&field.value, DATE_TAGS.contains(&number)) {
                Converted::Kept(value) => put(&mut tags, number, value),
                Converted::Omitted => tags.omitted += 1,
            }
        }
        for (number, offset) in self.pointers(context) {
            put(&mut tags, number, ExifValue::Int(offset.into()));
        }
        tags
    }

    /// The pointer tags of the IFD that `context` names, with their offsets.
    fn pointers(&self, context: Context) -> Vec<(u16, u32)> {
        let tiff = Tiff {
            buf: self.parsed.buf(),
            little_endian: self.parsed.little_endian(),
        };
        let Some(ifd0) = tiff.ifd0() else {
            return Vec::new();
        };
        let exif_ifd = tiff.pointer(ifd0, pointers::EXIF_OFFSET);
        let wanted: [(u16, Option<u32>); 3] = match context {
            Context::Tiff => [
                (pointers::EXIF_OFFSET, exif_ifd),
                (pointers::GPS_INFO, tiff.pointer(ifd0, pointers::GPS_INFO)),
                (pointers::INTEROP_OFFSET, None),
            ],
            _ => [
                (pointers::EXIF_OFFSET, None),
                (pointers::GPS_INFO, None),
                (
                    pointers::INTEROP_OFFSET,
                    exif_ifd.and_then(|ifd| tiff.pointer(ifd, pointers::INTEROP_OFFSET)),
                ),
            ],
        };
        wanted
            .into_iter()
            .filter_map(|(number, offset)| Some((number, offset?)))
            .collect()
    }
}
