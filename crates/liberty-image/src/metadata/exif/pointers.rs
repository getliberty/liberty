//! The sub-IFD pointers the reference keeps as ordinary tags: `ExifOffset`
//! and `GPSInfo` in IFD0 (`image`), `InteropOffset` in the EXIF IFD (`exif`).
//! `kamadak-exif` follows them and drops the fields, so the raw TIFF block is
//! scanned for the offsets: O(entries of one IFD), every read bounds-checked.

/// `ExifOffset` in IFD0.
pub(super) const EXIF_OFFSET: u16 = 0x8769;
/// `GPSInfo` in IFD0.
pub(super) const GPS_INFO: u16 = 0x8825;
/// `InteropOffset` in the EXIF IFD.
pub(super) const INTEROP_OFFSET: u16 = 0xA005;

/// A TIFF block with its byte order.
#[derive(Clone, Copy)]
pub(super) struct Tiff<'a> {
    pub(super) buf: &'a [u8],
    pub(super) little_endian: bool,
}

impl Tiff<'_> {
    fn u16_at(&self, at: usize) -> Option<u16> {
        let bytes: [u8; 2] = self.buf.get(at..at.checked_add(2)?)?.try_into().ok()?;
        Some(if self.little_endian {
            u16::from_le_bytes(bytes)
        } else {
            u16::from_be_bytes(bytes)
        })
    }

    fn u32_at(&self, at: usize) -> Option<u32> {
        let bytes: [u8; 4] = self.buf.get(at..at.checked_add(4)?)?.try_into().ok()?;
        Some(if self.little_endian {
            u32::from_le_bytes(bytes)
        } else {
            u32::from_be_bytes(bytes)
        })
    }

    /// Offset of IFD0.
    pub(super) fn ifd0(&self) -> Option<u32> {
        self.u32_at(4)
    }

    /// The value of the single-`LONG` entry `tag` of the IFD at `ifd`, if the
    /// IFD has one.
    pub(super) fn pointer(&self, ifd: u32, tag: u16) -> Option<u32> {
        let ifd = usize::try_from(ifd).ok()?;
        let count = usize::from(self.u16_at(ifd)?);
        (0..count).find_map(|i| {
            let entry = ifd.checked_add(2)?.checked_add(i.checked_mul(12)?)?;
            let is_single_long = self.u16_at(entry)? == tag
                && self.u16_at(entry + 2)? == 4
                && self.u32_at(entry + 4)? == 1;
            if is_single_long {
                self.u32_at(entry + 8)
            } else {
                None
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Little-endian block: IFD0 at 8 with one `ExifOffset` entry (value 26).
    fn block() -> Vec<u8> {
        let mut b = b"II*\0\x08\0\0\0\x01\0".to_vec();
        b.extend_from_slice(&[0x69, 0x87, 4, 0, 1, 0, 0, 0, 26, 0, 0, 0]);
        b
    }

    #[test]
    fn finds_a_pointer_and_misses_others() {
        let buf = block();
        let tiff = Tiff {
            buf: &buf,
            little_endian: true,
        };
        assert_eq!(tiff.ifd0(), Some(8));
        assert_eq!(tiff.pointer(8, EXIF_OFFSET), Some(26));
        assert_eq!(tiff.pointer(8, GPS_INFO), None);
    }

    #[test]
    fn truncated_or_wild_offsets_are_none_not_panics() {
        let buf = block();
        for cut in 0..buf.len() {
            let tiff = Tiff {
                buf: &buf[..cut],
                little_endian: true,
            };
            assert!(tiff.pointer(8, EXIF_OFFSET).is_none() || cut == buf.len());
        }
        let tiff = Tiff {
            buf: &buf,
            little_endian: true,
        };
        assert_eq!(tiff.pointer(u32::MAX, EXIF_OFFSET), None);
    }
}
