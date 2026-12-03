//! Budgets of media: the image pipeline and the asset service that serves
//! and stores what it transforms.
//!
//! - `image`: [`ImageLimits`] (transform parameters, decoding).
//! - `assets`: [`AssetLimits`] (uploads, compute, caches, blob GC),
//!   [`BlobTransportLimits`] (the S3 client) and the machine-scaled
//!   [`Parallelism`].

mod assets;
mod image;

pub use assets::{
    AssetLimits, BlobTransportLimits, GcBatch, GcGrace, GcGraceError, Parallelism,
    StagingAgeTooShort, StagingMaxAge, UploadMemoryBelowImageCap,
};
pub use image::ImageLimits;
