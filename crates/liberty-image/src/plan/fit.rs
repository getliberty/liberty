//! The `fit` modes: from region size and target box to window, resize and canvas sizes.

use crate::params::Fit;

use super::Size;
use super::target::{Target, scaled};

/// Sizes decided by the fit mode, before padding and limits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Fitted {
    /// Crop window size inside the region (`crop`, `min`), if it is smaller.
    pub(super) window: Option<Size>,
    /// Size the windowed region is resized to.
    pub(super) resize: Size,
    /// Canvas size before padding.
    pub(super) canvas: Size,
}

impl Fitted {
    fn plain(resize: Size) -> Self {
        Self {
            window: None,
            resize,
            canvas: resize,
        }
    }
}

/// Applies `fit` to an oriented `region` and a `target` box.
pub(super) fn fit(mode: Fit, region: Size, target: Target) -> Fitted {
    let no_upscale = matches!(mode, Fit::Max | Fit::FillMax | Fit::Min);
    match (target.width, target.height) {
        (None, None) => Fitted::plain(region),
        (Some(width), None) if no_upscale && width >= region.width => Fitted::plain(region),
        (None, Some(height)) if no_upscale && height >= region.height => Fitted::plain(region),
        (Some(width), None) => {
            Fitted::plain(Size::new(width, scaled(region.height, width, region.width)))
        }
        (None, Some(height)) => Fitted::plain(Size::new(
            scaled(region.width, height, region.height),
            height,
        )),
        (Some(width), Some(height)) => fit_box(mode, region, Size::new(width, height)),
    }
}

fn fit_box(mode: Fit, region: Size, target: Size) -> Fitted {
    match mode {
        Fit::Clip => Fitted::plain(contain(region, target)),
        Fit::Max => Fitted::plain(contain_no_upscale(region, target)),
        Fit::Scale => Fitted::plain(target),
        Fit::Fill => Fitted {
            window: None,
            resize: contain(region, target),
            canvas: target,
        },
        Fit::FillMax => Fitted {
            window: None,
            resize: contain_no_upscale(region, target),
            canvas: target,
        },
        Fit::Crop => {
            let window = cover_window(region, target);
            Fitted {
                window: (window != region).then_some(window),
                resize: target,
                canvas: target,
            }
        }
        Fit::Min => {
            let window = cover_window(region, target);
            let resize = if target.width > window.width || target.height > window.height {
                window
            } else {
                target
            };
            Fitted {
                window: (window != region).then_some(window),
                resize,
                canvas: resize,
            }
        }
    }
}

/// The largest size with the region's aspect ratio inside `target`.
fn contain(region: Size, target: Size) -> Size {
    let width_limited = u64::from(target.width) * u64::from(region.height)
        <= u64::from(target.height) * u64::from(region.width);
    if width_limited {
        Size::new(
            target.width,
            scaled(region.height, target.width, region.width),
        )
    } else {
        Size::new(
            scaled(region.width, target.height, region.height),
            target.height,
        )
    }
}

fn contain_no_upscale(region: Size, target: Size) -> Size {
    if target.width >= region.width && target.height >= region.height {
        region
    } else {
        contain(region, target)
    }
}

/// The largest window with the target's aspect ratio inside the region.
fn cover_window(region: Size, target: Size) -> Size {
    let target_wider = u64::from(target.width) * u64::from(region.height)
        > u64::from(target.height) * u64::from(region.width);
    if target_wider {
        let height = scaled(region.width, target.height, target.width).min(region.height);
        Size::new(region.width, height)
    } else {
        let width = scaled(region.height, target.width, target.height).min(region.width);
        Size::new(width, region.height)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn boxed(width: Option<u32>, height: Option<u32>) -> Target {
        Target {
            width,
            height,
            pad: 0,
        }
    }

    #[test]
    fn cover_window_keeps_target_aspect() {
        assert_eq!(
            cover_window(Size::new(400, 300), Size::new(100, 100)),
            Size::new(300, 300)
        );
        assert_eq!(
            cover_window(Size::new(400, 300), Size::new(200, 50)),
            Size::new(400, 100)
        );
    }

    #[test]
    fn crop_without_aspect_change_has_no_window() {
        let fitted = fit(Fit::Crop, Size::new(400, 300), boxed(Some(200), Some(150)));
        assert_eq!(fitted.window, None);
        assert_eq!(fitted.resize, Size::new(200, 150));
    }

    #[test]
    fn single_side_scales_proportionally() {
        let fitted = fit(Fit::Clip, Size::new(4000, 3000), boxed(Some(800), None));
        assert_eq!(fitted.resize, Size::new(800, 600));
        let fitted = fit(Fit::Max, Size::new(400, 300), boxed(None, Some(600)));
        assert_eq!(fitted.resize, Size::new(400, 300));
    }
}
