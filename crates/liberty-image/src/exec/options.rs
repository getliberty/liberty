//! [`ExecOptions`]: server-side settings for preparing and executing
//! requests, and the decoder limits derived from the pixel budget.
//!
//! Every budget comes from `liberty_core::Limits::DEFAULT.image` (the one
//! home): `max_input_pixels` here (and the per-request decode byte budget
//! derived from it), `max_effect_cost` in
//! [`PlanLimits`](crate::plan::PlanLimits). The process-wide
//! `decode_memory_bytes` is the server's: its compute pool weighs each
//! render's `peak_bytes` against it, and refuses one that could never fit.

use liberty_core::Limits;

use super::ExecError;
use crate::compat::CompatPolicy;
use crate::encode::FormatPolicy;
use crate::plan::PlanLimits;

/// Server-side execution settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ExecOptions {
    /// Output size and effect cost limits for planning (part of every cache key).
    pub limits: PlanLimits,
    /// Largest source a render may decode, in pixels (decompression-bomb
    /// guard); defaults to `Limits::DEFAULT.image.max_input_pixels`.
    pub max_input_pixels: u64,
    /// Behaviour not yet verified against Sanity's CDN.
    pub compat: CompatPolicy,
}

impl Default for ExecOptions {
    fn default() -> Self {
        Self {
            limits: PlanLimits::default(),
            max_input_pixels: Limits::DEFAULT.image.max_input_pixels,
            compat: CompatPolicy::default(),
        }
    }
}

impl ExecOptions {
    /// The format negotiation policy these options imply.
    pub fn format_policy(&self) -> FormatPolicy {
        FormatPolicy {
            avif: self.compat.auto_format_avif,
        }
    }
}

/// Refuses a `width`×`height` source over `max_pixels`
/// ([`ExecError::TooLarge`]). O(1).
pub(super) fn within_pixels(width: u32, height: u32, max_pixels: u64) -> Result<(), ExecError> {
    if u64::from(width) * u64::from(height) > max_pixels {
        Err(ExecError::TooLarge {
            width,
            height,
            limit: max_pixels,
        })
    } else {
        Ok(())
    }
}
