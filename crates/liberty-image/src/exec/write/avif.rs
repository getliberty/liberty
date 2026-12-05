//! AVIF output (`ravif`, rav1e). Pixels are reinterpreted in place
//! (`rgb::FromSlice`), not rebuilt.
//!
//! Each encode runs strictly on the calling thread
//! (`liberty_core::ThreadPlan::THREADS_PER_ENCODE`, one; `ravif` and
//! `rav1e` built without `threading`, which `.config/deny.toml` bans):
//! parallelism comes from `liberty-assets` compute permits (one per core),
//! never from a second thread pool inside the encoder, rayon's global pool
//! included (`tests/it/encode_threads.rs`).

use image::DynamicImage;
use liberty_core::ThreadPlan;
use rgb::FromSlice;

use crate::encode::OutputFormat;
use crate::exec::ExecError;

const FORMAT: OutputFormat = OutputFormat::Avif;
/// Encoder speed (1 slowest … 10 fastest).
pub(crate) const DEFAULT_SPEED: u8 = 8;

/// Builds a single-threaded AVIF encoder so each encode stays inside its
/// compute permit and uses one tile. Rejects out-of-range quality or speed
/// before `ravif` can assert.
fn encoder(quality: u8, speed: u8) -> Result<ravif::Encoder<'static>, ExecError> {
    if !(1..=100).contains(&quality) {
        return Err(ExecError::encode(
            FORMAT,
            format!("quality {quality} outside 1..=100"),
        ));
    }
    if !(1..=10).contains(&speed) {
        return Err(ExecError::encode(
            FORMAT,
            format!("speed {speed} outside 1..=10"),
        ));
    }
    Ok(ravif::Encoder::new()
        .with_quality(f32::from(quality))
        .with_speed(speed)
        .with_num_threads(Some(ThreadPlan::THREADS_PER_ENCODE.get())))
}

/// Encodes `image` at `quality` (`1..=100`) and `speed` (`1..=10`) on the
/// calling thread.
pub fn encode(image: &DynamicImage, quality: u8, speed: u8) -> Result<Vec<u8>, ExecError> {
    let width = usize::try_from(image.width()).map_err(|e| ExecError::encode(FORMAT, e))?;
    let height = usize::try_from(image.height()).map_err(|e| ExecError::encode(FORMAT, e))?;
    let encoder = encoder(quality, speed)?;
    let encoded = match image {
        DynamicImage::ImageRgba8(buffer) => {
            encoder.encode_rgba(ravif::Img::new(buffer.as_raw().as_rgba(), width, height))
        }
        DynamicImage::ImageRgb8(buffer) => {
            encoder.encode_rgb(ravif::Img::new(buffer.as_raw().as_rgb(), width, height))
        }
        _ => return Err(ExecError::encode(FORMAT, "expected 8-bit RGB or RGBA")),
    };
    encoded
        .map(|image| image.avif_file)
        .map_err(|e| ExecError::encode(FORMAT, e))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encoder_pins_one_thread() {
        let enc = encoder(60, DEFAULT_SPEED).unwrap();
        let debug = format!("{enc:?}");
        assert!(
            debug.contains("threads: Some(1)"),
            "expected threads: Some(1) in encoder debug output: {debug}"
        );
    }

    #[test]
    fn encoder_rejects_out_of_range_quality_and_speed() {
        assert!(encoder(0, DEFAULT_SPEED).is_err());
        assert!(encoder(101, DEFAULT_SPEED).is_err());
        assert!(encoder(60, 0).is_err());
        assert!(encoder(60, 11).is_err());
        assert!(encoder(1, 1).is_ok());
        assert!(encoder(100, 10).is_ok());
    }
}
