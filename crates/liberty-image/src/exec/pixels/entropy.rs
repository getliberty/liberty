//! `crop=entropy`: slide the crop window along its free axis and keep the
//! position whose luminance histogram has the highest Shannon entropy.

use image::DynamicImage;

use crate::exec::ExecError;
use crate::params::Rect;
use crate::plan::{Point, Size};

/// Longest side of the sampling grid; keeps the search cheap on large images.
const GRID: u32 = 128;
/// Histogram bins for luminance.
const BINS: usize = 32;

/// The most detailed position of a `window` inside `region` of `image`,
/// relative to the region's top-left corner.
pub(super) fn entropy_position(
    image: &DynamicImage,
    region: Rect,
    window: Size,
) -> Result<Point, ExecError> {
    let step = (region.width.max(region.height) / GRID).max(1);
    let grid_w = (region.width / step).max(1);
    let grid_h = (region.height / step).max(1);
    let luma = sample_luma(image, region, step, Size::new(grid_w, grid_h))?;
    let win_w = (window.width / step).clamp(1, grid_w);
    let win_h = (window.height / step).clamp(1, grid_h);

    let free_x = region.width.saturating_sub(window.width);
    let free_y = region.height.saturating_sub(window.height);
    let horizontal = free_x >= free_y;
    let positions = if horizontal {
        grid_w - win_w
    } else {
        grid_h - win_h
    };

    let mut best = (f64::MIN, 0);
    for offset in 0..=positions {
        let (x, y) = if horizontal { (offset, 0) } else { (0, offset) };
        let score = window_entropy(
            &luma,
            grid_w,
            Rect {
                left: x,
                top: y,
                width: win_w,
                height: win_h,
            },
        );
        if score > best.0 {
            best = (score, offset);
        }
    }
    let pixels = best.1.saturating_mul(step);
    Ok(if horizontal {
        Point {
            x: pixels.min(free_x),
            y: free_y / 2,
        }
    } else {
        Point {
            x: free_x / 2,
            y: pixels.min(free_y),
        }
    })
}

/// Nearest-neighbour samples of Rec. 601 luma (0–255) on a coarse grid.
fn sample_luma(
    image: &DynamicImage,
    region: Rect,
    step: u32,
    grid: Size,
) -> Result<Vec<u8>, ExecError> {
    let rgb = image.as_rgb8();
    let rgba = image.as_rgba8();
    let mut out = Vec::with_capacity(grid.width as usize * grid.height as usize);
    for gy in 0..grid.height {
        for gx in 0..grid.width {
            let px = region.left + (gx * step).min(region.width - 1);
            let py = region.top + (gy * step).min(region.height - 1);
            let color = match (rgb, rgba) {
                (Some(buffer), _) => buffer.get_pixel(px, py).0,
                (None, Some(buffer)) => {
                    let [red, green, blue, _] = buffer.get_pixel(px, py).0;
                    [red, green, blue]
                }
                (None, None) => return Err(ExecError::PixelType(image.color())),
            };
            let [red, green, blue] = color.map(u32::from);
            let luma = (red * 299 + green * 587 + blue * 114) / 1000;
            // Weights summing to 1000 keep the luma of bytes at most 255.
            let luma = luma.min(255) as u8;
            out.push(luma);
        }
    }
    Ok(out)
}

/// Entropy of `window` in the `stride`-wide `luma` grid.
///
/// Invariant (from [`entropy_position`]): the window lies inside the grid, so
/// every row slice below is in bounds. A violation is a bug and panics rather
/// than being counted as black.
fn window_entropy(luma: &[u8], stride: u32, window: Rect) -> f64 {
    let mut histogram = [0_u32; BINS];
    let (left, width) = (window.left as usize, window.width as usize);
    let rows = luma
        .chunks_exact(stride as usize)
        .skip(window.top as usize)
        .take(window.height as usize);
    for row in rows {
        for &value in &row[left..left + width] {
            histogram[usize::from(value) * BINS / 256] += 1;
        }
    }
    let total = f64::from(window.width * window.height);
    histogram
        .iter()
        .filter(|&&count| count > 0)
        .map(|&count| {
            let p = f64::from(count) / total;
            -p * p.log2()
        })
        .sum()
}

#[cfg(test)]
mod tests {
    use image::{Rgb, RgbImage};

    use super::*;

    #[test]
    fn finds_the_detailed_half() {
        // Flat grey left half, noisy right half.
        let image = RgbImage::from_fn(200, 100, |x, y| {
            if x < 100 {
                Rgb([128, 128, 128])
            } else {
                let v = u8::try_from((x * 37 + y * 91) % 256).unwrap();
                Rgb([v, v, v])
            }
        });
        let image = DynamicImage::ImageRgb8(image);
        let point = entropy_position(&image, Rect::full(200, 100), Size::new(100, 100)).unwrap();
        assert_eq!(point, Point { x: 100, y: 0 });
    }

    #[test]
    fn vertical_free_axis() {
        let image = RgbImage::from_fn(50, 300, |x, y| {
            if y < 200 {
                Rgb([0, 0, 0])
            } else {
                let v = u8::try_from((x * 53 + y * 17) % 256).unwrap();
                Rgb([v, v, v])
            }
        });
        let image = DynamicImage::ImageRgb8(image);
        let point = entropy_position(&image, Rect::full(50, 300), Size::new(50, 100)).unwrap();
        assert_eq!(point, Point { x: 0, y: 200 });
    }

    #[test]
    fn other_pixel_types_are_an_error_not_black() {
        let image =
            DynamicImage::ImageLuma8(image::GrayImage::from_pixel(20, 20, image::Luma([9])));
        let result = entropy_position(&image, Rect::full(20, 20), Size::new(10, 20));
        assert!(matches!(
            result,
            Err(ExecError::PixelType(image::ColorType::L8))
        ));
    }
}
