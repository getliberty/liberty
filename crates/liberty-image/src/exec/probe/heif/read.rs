//! [`probe`]: the format (from the `ftyp` brands, else the primary item's
//! coding) and the facts of the primary item (displayed size, alpha), in
//! one walk of the file.

use liberty_core::ImageLimits;

use super::boxes::{FILE, Fields, FourCc, Walk};
use super::error::HeifError;
use super::items::ItemIndex;
use crate::encode::SourceFormat;

const FTYP: FourCc = FourCc(*b"ftyp");
const META: FourCc = FourCc(*b"meta");
const ISPE: FourCc = FourCc(*b"ispe");
const IROT: FourCc = FourCc(*b"irot");
const DIMG: FourCc = FourCc(*b"dimg");
const GRID: FourCc = FourCc(*b"grid");

/// The largest `ftyp` body read: real ones hold a handful of brands.
const MAX_FTYP_BYTES: usize = 4 << 10;

const AVIF_BRANDS: [[u8; 4]; 2] = [*b"avif", *b"avis"];
const HEIC_BRANDS: [[u8; 4]; 6] = [*b"heic", *b"heix", *b"heim", *b"heis", *b"hevc", *b"hevx"];
/// Brands of any HEIF image or sequence: the coding is the primary item's.
const HEIF_BRANDS: [[u8; 4]; 2] = [*b"mif1", *b"msf1"];

/// Header facts of an AVIF or HEIC image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct HeifFacts {
    /// [`SourceFormat::Avif`] or [`SourceFormat::Heic`].
    pub(crate) format: SourceFormat,
    /// Width as displayed (after `irot`).
    pub(crate) width: u32,
    /// Height as displayed (after `irot`).
    pub(crate) height: u32,
    /// The primary item has an alpha plane.
    pub(crate) has_alpha: bool,
}

/// What the `ftyp` brands say a file is.
enum Brand {
    /// An AVIF or HEIC brand, the major one first, then the compatible ones.
    Image(SourceFormat),
    /// Only `mif1`/`msf1`: the primary item's coding decides.
    Undeclared,
    /// No HEIF image brand (MP4, `QuickTime`, …).
    NoImage,
}

/// Reads a file whose first box is `ftyp`: `None` when it holds no AVIF or
/// HEIC image (other brands, or a bare `mif1` whose primary item is coded
/// otherwise), else the facts. One walk: the brands, then the `meta` box.
pub(crate) fn probe(bytes: &[u8], limits: &ImageLimits) -> Result<Option<HeifFacts>, HeifError> {
    let declared = match brand(bytes)? {
        Brand::Image(format) => Some(format),
        Brand::Undeclared => None,
        Brand::NoImage => return Ok(None),
    };
    let mut walk = Walk::new(limits.max_heif_boxes);
    let meta = top_level_meta(&mut walk, bytes, limits.max_heif_meta_bytes)?;
    let index = ItemIndex::read(&mut walk, meta)?;
    let Some(format) = declared.or_else(|| coding(&index)) else {
        return Ok(None);
    };
    let (width, height) = displayed_size(&index)?;
    Ok(Some(HeifFacts {
        format,
        width,
        height,
        has_alpha: index.has_alpha()?,
    }))
}

/// The brand of the `ftyp` box that starts `bytes`. A size-0 `ftyp` (one
/// running to the end of the file) and one over [`MAX_FTYP_BYTES`] are
/// malformed. O(brands).
fn brand(bytes: &[u8]) -> Result<Brand, HeifError> {
    if bytes.first_chunk::<4>() == Some(&[0; 4]) {
        return Err(HeifError::Malformed("an `ftyp` box of size 0"));
    }
    let (_, ftyp, _) = Walk::new(1).split(FILE, bytes)?;
    if ftyp.len() > MAX_FTYP_BYTES {
        return Err(HeifError::Malformed("an `ftyp` box over 4 KiB"));
    }
    let mut fields = Fields::new(FTYP, ftyp);
    let major: [u8; 4] = fields.array()?;
    let _minor_version: [u8; 4] = fields.array()?;
    let (compatible, _partial_brand) = fields.rest().as_chunks::<4>();
    let image = |brand: &[u8; 4]| {
        if AVIF_BRANDS.contains(brand) {
            Some(SourceFormat::Avif)
        } else if HEIC_BRANDS.contains(brand) {
            Some(SourceFormat::Heic)
        } else {
            None
        }
    };
    let declared = image(&major).or_else(|| compatible.iter().find_map(image));
    Ok(match declared {
        Some(format) => Brand::Image(format),
        None if std::iter::once(&major)
            .chain(compatible)
            .any(|brand| HEIF_BRANDS.contains(brand)) =>
        {
            Brand::Undeclared
        }
        None => Brand::NoImage,
    })
}

/// The body of the first top-level `meta` box, within the limit.
fn top_level_meta<'a>(walk: &mut Walk, bytes: &'a [u8], max: u64) -> Result<&'a [u8], HeifError> {
    let mut rest = bytes;
    while !rest.is_empty() {
        let (kind, body, next) = walk.split(FILE, rest)?;
        if kind == META {
            let size = body.len() as u64;
            if size > max {
                return Err(HeifError::MetaTooLarge { size, limit: max });
            }
            return Ok(body);
        }
        rest = next;
    }
    Err(HeifError::Malformed("no top-level `meta` box"))
}

/// The primary item's `ispe`, its sides swapped by an odd `irot`.
fn displayed_size(index: &ItemIndex<'_>) -> Result<(u32, u32), HeifError> {
    let ispe = index
        .property(index.primary, ISPE)
        .ok_or(HeifError::Malformed(
            "the primary item has no `ispe` property",
        ))?;
    let (_version, _flags, mut ispe) = Fields::full(ISPE, ispe)?;
    let (width, height) = (ispe.u32()?, ispe.u32()?);
    let quarter_turns = match index.property(index.primary, IROT) {
        Some(irot) => Fields::new(IROT, irot).u8()? & 0b11,
        None => 0,
    };
    Ok(if quarter_turns % 2 == 1 {
        (height, width)
    } else {
        (width, height)
    })
}

/// AVIF or HEIC by the primary item's type, or for a grid its first tile's.
fn coding(index: &ItemIndex<'_>) -> Option<SourceFormat> {
    let mut kind = index.item_type(index.primary)?;
    if kind == GRID {
        let (_, tile) = index
            .references(DIMG)
            .find(|&(from, _)| from == index.primary)?;
        kind = index.item_type(tile)?;
    }
    match &kind.0 {
        b"av01" => Some(SourceFormat::Avif),
        b"hvc1" => Some(SourceFormat::Heic),
        _ => None,
    }
}
