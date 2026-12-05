//! Errors raised while planning a transform.

/// Parameters that cannot be applied to this particular source image.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PlanError {
    /// The source image has a zero dimension.
    #[error("source image has no pixels")]
    EmptySource,
    /// `rect` lies entirely outside the source image.
    #[error("`rect` lies outside the {width}x{height} source image")]
    RectOutsideImage {
        /// Source width.
        width: u32,
        /// Source height.
        height: u32,
    },
    /// A `blur` or `sharp` would cost more than `PlanLimits::max_effect_cost`
    /// (resized pixels × kernel radius) and the policy rejects out-of-range values.
    #[error("the effect costs {cost}, over the limit of {limit} (pixels × kernel radius)")]
    EffectTooCostly {
        /// Resized pixels × kernel radius.
        cost: u64,
        /// The configured limit.
        limit: u64,
    },
}
