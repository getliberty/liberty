//! ISOBMFF box framing (ISO/IEC 14496-12 §4.2): [`Walk`] splits boxes off
//! a borrowed slice under a box budget, [`Fields`] reads a box's fields.
//!
//! Technique of mp4parse-rust (`mp4parse/src/lib.rs`: `read_box_header`,
//! `BoxIter`, `BMFFBox` limited to its own size) and libheif
//! (`libheif/box.cc`: `BoxHeader::parse_header`): every size is checked
//! against its container before use; a child never reads past its parent.
//! Here boxes are sub-slices, so a skip is O(1) and nothing is copied.

use std::fmt;

use super::error::HeifError;

/// A box type.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct FourCc(pub(super) [u8; 4]);

impl fmt::Display for FourCc {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0
            .iter()
            .try_for_each(|&byte| write!(f, "{}", char::from(byte).escape_default()))
    }
}

impl fmt::Debug for FourCc {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

/// The pseudo-type of the file itself, the container of top-level boxes.
pub(super) const FILE: FourCc = FourCc(*b"file");

/// A box budget (`ImageLimits::max_heif_boxes`): each split box spends one.
pub(super) struct Walk {
    max_boxes: u32,
    boxes_left: u32,
}

impl Walk {
    pub(super) fn new(max_boxes: u32) -> Self {
        Self {
            max_boxes,
            boxes_left: max_boxes,
        }
    }

    /// Calls `visit` with the type and body of each box in `body`, the
    /// contents of a `parent` box. O(boxes).
    pub(super) fn each<'a>(
        &mut self,
        parent: FourCc,
        mut body: &'a [u8],
        mut visit: impl FnMut(&mut Self, FourCc, &'a [u8]) -> Result<(), HeifError>,
    ) -> Result<(), HeifError> {
        while !body.is_empty() {
            let (kind, content, rest) = self.split(parent, body)?;
            visit(self, kind, content)?;
            body = rest;
        }
        Ok(())
    }

    /// The first box of `bytes` (inside `parent`): its type, its body and
    /// what follows it. Size 1 is a 64-bit size; size 0 runs to the end.
    pub(super) fn split<'a>(
        &mut self,
        parent: FourCc,
        bytes: &'a [u8],
    ) -> Result<(FourCc, &'a [u8], &'a [u8]), HeifError> {
        self.boxes_left = self
            .boxes_left
            .checked_sub(1)
            .ok_or(HeifError::TooManyBoxes {
                limit: self.max_boxes,
            })?;
        if bytes.len() < 8 {
            return Err(HeifError::Truncated(parent));
        }
        let mut header = Fields::new(parent, bytes);
        let size = header.u32()?;
        let kind = FourCc(header.array()?);
        let size = match size {
            0 => bytes.len() as u64,
            1 if header.rest.len() < 8 => return Err(HeifError::Truncated(kind)),
            1 => header.u64()?,
            size => u64::from(size),
        };
        let header_len = bytes.len() - header.rest.len();
        let (whole, rest) = usize::try_from(size)
            .ok()
            .and_then(|size| bytes.split_at_checked(size))
            .ok_or(HeifError::Truncated(kind))?;
        let body = whole
            .get(header_len..)
            .ok_or(HeifError::Malformed("a box size smaller than its header"))?;
        Ok((kind, body, rest))
    }
}

/// A cursor over the fields of one box.
pub(super) struct Fields<'a> {
    of: FourCc,
    rest: &'a [u8],
}

impl<'a> Fields<'a> {
    pub(super) fn new(of: FourCc, body: &'a [u8]) -> Self {
        Self { of, rest: body }
    }

    /// A full box's body: its version, its 24 flag bits, and the fields after them.
    pub(super) fn full(of: FourCc, body: &'a [u8]) -> Result<(u8, u32, Self), HeifError> {
        let mut fields = Self::new(of, body);
        let [version, flags @ ..] = fields.array::<4>()?;
        let [a, b, c] = flags;
        Ok((version, u32::from_be_bytes([0, a, b, c]), fields))
    }

    /// The fields not read yet.
    pub(super) fn rest(&self) -> &'a [u8] {
        self.rest
    }

    pub(super) fn array<const N: usize>(&mut self) -> Result<[u8; N], HeifError> {
        let (head, tail) = self
            .rest
            .split_first_chunk::<N>()
            .ok_or(HeifError::Short(self.of))?;
        self.rest = tail;
        Ok(*head)
    }

    pub(super) fn u8(&mut self) -> Result<u8, HeifError> {
        let [byte] = self.array()?;
        Ok(byte)
    }

    pub(super) fn u16(&mut self) -> Result<u16, HeifError> {
        self.array().map(u16::from_be_bytes)
    }

    pub(super) fn u32(&mut self) -> Result<u32, HeifError> {
        self.array().map(u32::from_be_bytes)
    }

    fn u64(&mut self) -> Result<u64, HeifError> {
        self.array().map(u64::from_be_bytes)
    }

    /// An item id: 32-bit when `wide`, else 16-bit.
    pub(super) fn id(&mut self, wide: bool) -> Result<u32, HeifError> {
        if wide {
            self.u32()
        } else {
            self.u16().map(u32::from)
        }
    }
}

/// Whether a full box of `version` has 32-bit item ids (version 1) rather
/// than 16-bit ones (version 0).
pub(super) fn wide_ids(of: FourCc, version: u8) -> Result<bool, HeifError> {
    match version {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(HeifError::Unsupported {
            of,
            what: "a version above 1",
        }),
    }
}
