//! [`prepare`]: everything about a request that can be decided without the
//! asset's bytes: passthrough, `fm=json`, output format and plan. The
//! response's labels (type, name, validators) are the server's; the cache
//! key is computed on demand ([`Prepared::cache_key`]).

use bytes::Bytes;
use liberty_core::{Sha1Hex, Sha256Hex};

use crate::compat::Animation;

use super::cache_key::cache_key;
use super::cost::{DecodeCost, RenderShape};
use super::write::describe;
use super::{AssetMeta, ExecError, ExecOptions};
use crate::encode::{OutputFormat, SourceFormat, quality, select_format};
use crate::params::TransformParams;
use crate::plan::{ColorMode, Size, TransformPlan, plan};

/// What [`execute`](super::execute) will do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Serve the stored bytes unchanged.
    Passthrough,
    /// Serve this `fm=json` description.
    Describe(Bytes),
    /// Decode, render and encode.
    Render {
        /// The geometry, effects and colour handling.
        plan: TransformPlan,
        /// The output format.
        format: OutputFormat,
        /// Encoder quality, where the format has one.
        quality: Option<u8>,
        /// JPEG decode shrink factor (1, 2, 4 or 8): [`TransformPlan::max_shrink`],
        /// or larger when the decode would not fit the per-request budget.
        shrink: u32,
        /// An animation over the pixel limit, rendered as a still of its
        /// first frame.
        still: bool,
        /// The whole render's estimated peak heap in bytes (decode,
        /// resize, orientation, effects, composition and encode; the peak
        /// table, `exec/cost`): the weight the server's compute pool holds
        /// against its `decode_memory_bytes` while it executes, and refuses
        /// when it could never fit.
        peak_bytes: u64,
    },
}

/// A request decided from parameters and header facts only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prepared {
    /// What to do with the bytes.
    pub action: Action,
    /// The output format was chosen from `Accept`: the response must carry
    /// `Vary: Accept`.
    pub varies_on_accept: bool,
    pub(super) source_format: SourceFormat,
    pub(super) options: ExecOptions,
}

impl Prepared {
    /// Identifies the output bytes of this request for the asset whose
    /// SHA-1 is `asset`: the asset, the action and the options the bytes
    /// depend on. One SHA-256 over O(1) bytes, no allocation.
    pub fn cache_key(&self, asset: &Sha1Hex) -> Sha256Hex {
        cache_key(asset, &self.action, &self.options)
    }
}

/// Decides a request from the asset's header facts `meta`.
pub fn prepare(
    params: &TransformParams,
    meta: &AssetMeta,
    accept: Option<&str>,
    options: &ExecOptions,
) -> Result<Prepared, ExecError> {
    let decided = |action| Prepared {
        action,
        varies_on_accept: false,
        source_format: meta.format,
        options: *options,
    };
    if params.format == Some(OutputFormat::Json) {
        return Ok(decided(Action::Describe(Bytes::from(describe(meta)))));
    }
    // An animation over the pixel limit over all frames is transformed as a
    // static first frame, never served whole (Sanity's documented behaviour).
    let static_only = meta.animated && meta.all_frame_pixels() > options.max_input_pixels;
    let animated_original = meta.animated
        && !static_only
        && options.compat.animation == Animation::ServeOriginal
        && params.frame.is_none();
    if meta.format == SourceFormat::Svg || animated_original {
        return Ok(decided(Action::Passthrough));
    }
    if !meta.format.is_decodable() {
        let source = Size::new(meta.width, meta.height);
        return if leaves_pixels_alone(params, source, options) {
            Ok(decided(Action::Passthrough))
        } else {
            Err(ExecError::UnsupportedFormat)
        };
    }
    let (action, varies_on_accept) = render_action(params, meta, accept, options, static_only)?;
    Ok(Prepared {
        varies_on_accept,
        ..decided(action)
    })
}

/// Decides a decodable asset: output format, plan and decode budget, or
/// passthrough when the plan changes nothing; and whether the format was
/// chosen from `Accept`.
fn render_action(
    params: &TransformParams,
    meta: &AssetMeta,
    accept: Option<&str>,
    options: &ExecOptions,
    static_only: bool,
) -> Result<(Action, bool), ExecError> {
    let source = Size::new(meta.width, meta.height);
    let choice = select_format(
        params,
        meta.format,
        meta.has_alpha,
        accept,
        options.format_policy(),
    );
    let mut plan = plan(params, source, options.limits, &options.compat)?;
    if !choice.format.carries_icc() {
        // A profile the output cannot carry would leave its pixels misread.
        plan.color = ColorMode::Srgb;
    }
    if plan.is_identity(source.width, source.height)
        && !static_only
        && params.quality.is_none()
        && keeps_source_format(meta.format, choice.format)
    {
        return Ok((Action::Passthrough, choice.varies_on_accept));
    }
    let quality = quality(choice.format, params.quality);
    let (cost, peak_bytes) = admit_render(meta, &plan, choice.format, options)?;
    let action = Action::Render {
        plan,
        format: choice.format,
        quality,
        shrink: cost.shrink,
        still: static_only,
        peak_bytes,
    };
    Ok((action, choice.varies_on_accept))
}

/// Admits the decode under the per-request pixel budget: the decode's
/// cost (its shrink) and the render's estimated peak heap in bytes.
fn admit_render(
    meta: &AssetMeta,
    plan: &TransformPlan,
    format: OutputFormat,
    options: &ExecOptions,
) -> Result<(DecodeCost, u64), ExecError> {
    let source = Size::new(meta.width, meta.height);
    let cost = meta.admit_decode(plan.max_shrink(), options.max_input_pixels)?;
    let peak_bytes = RenderShape::new(cost, source, meta.has_alpha, plan, format).peak_bytes();
    Ok((cost, peak_bytes))
}

/// Whether a request for an undecodable asset can be answered with the original.
fn leaves_pixels_alone(params: &TransformParams, source: Size, options: &ExecOptions) -> bool {
    let presentation_only = TransformParams {
        download: None,
        auto_format: false,
        ..params.clone()
    };
    if presentation_only == TransformParams::default() {
        return true;
    }
    params.format.is_none()
        && params.quality.is_none()
        && plan(params, source, options.limits, &options.compat)
            .is_ok_and(|plan| plan.is_identity(source.width, source.height))
}

fn keeps_source_format(source: SourceFormat, output: OutputFormat) -> bool {
    matches!(
        (source, output),
        (
            SourceFormat::Jpeg,
            OutputFormat::Jpeg { progressive: false }
        ) | (SourceFormat::Png, OutputFormat::Png)
            | (SourceFormat::Webp, OutputFormat::Webp)
            | (SourceFormat::Gif, OutputFormat::Gif)
    )
}
