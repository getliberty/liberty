//! [`ImageLimits`]: image transformation parameters and decoding, and
//! their defaults ([`ImageLimits::DEFAULT`]).

/// Bounds on image transformation parameters and on decoding a source.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ImageLimits {
    /// Largest width or height (`w`, `h`, `max-w`, …) in pixels; Sanity's
    /// image API refuses larger values.
    pub max_dimension: u32,
    /// Largest source a transform may decode, in pixels (Sanity's
    /// documented 256 megapixels), checked from the header before any
    /// pixel is allocated (decompression-bomb guard). An animation over it
    /// in pixels over all frames (`width × height × frames`) is transformed
    /// as a static first frame, as Sanity does. Uploads of any size are
    /// stored; one decode's bytes are bounded by the decode peak budget
    /// derived from this limit (`liberty-image`).
    pub max_input_pixels: u64,
    /// Work of one unsharp mask (`sharp`): output pixels × kernel radius.
    /// Blur is not counted: it is a box blur, O(pixels) at any strength.
    pub max_effect_cost: u64,
    /// Largest `meta` box of a HEIF file (AVIF, HEIC) whose header the
    /// probe walks for the size, in bytes; a larger one is refused as a
    /// decoder limit. Real files hold a few KiB: item and property boxes,
    /// an ICC profile in `colr`, gain-map items.
    pub max_heif_meta_bytes: u64,
    /// Most ISOBMFF boxes one HEIF header walk may split, top-level and
    /// nested together; past it the file is refused as a decoder limit. A
    /// real file has tens to a few hundred (an iPhone grid photo about 60);
    /// the cap bounds the work on a file of empty boxes and the size of the
    /// walker's property table.
    pub max_heif_boxes: u32,
}

impl ImageLimits {
    /// The defaults (`Limits::DEFAULT.image`).
    pub const DEFAULT: Self = Self {
        max_dimension: 100_000,
        max_input_pixels: 256_000_000,
        max_effect_cost: 1 << 34,
        max_heif_meta_bytes: 256 << 10,
        max_heif_boxes: 6144,
    };
}
