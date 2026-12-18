//! A least-significant-bit-first bit writer: the bit order of GIF's LZW
//! codes and of a WebP lossless (VP8L) stream.

/// Bits appended LSB first into bytes.
#[derive(Default)]
pub(super) struct Bits {
    bytes: Vec<u8>,
    /// Bits already used in the last byte (0 when it is full or absent).
    used: u32,
}

impl Bits {
    /// Appends the low `count` bits of `value`, least significant first.
    pub(super) fn put(&mut self, value: u32, count: u32) {
        for bit in 0..count {
            if self.used == 0 {
                self.bytes.push(0);
            }
            if value >> bit & 1 == 1
                && let Some(last) = self.bytes.last_mut()
            {
                *last |= 1 << self.used;
            }
            self.used = (self.used + 1) % 8;
        }
    }

    /// The bytes, the last one padded with zero bits.
    pub(super) fn finish(self) -> Vec<u8> {
        self.bytes
    }
}

#[cfg(test)]
mod tests {
    use super::Bits;

    #[test]
    fn bits_fill_each_byte_from_its_low_end() {
        let mut bits = Bits::default();
        bits.put(0b101, 3);
        bits.put(0b11111, 5);
        bits.put(1, 1);
        assert_eq!(bits.finish(), [0b1111_1101, 0b1]);
    }
}
