//! A Vibrant-style palette (the algorithm family Sanity's `palette` comes
//! from): bucket colours, then pick the best cluster per swatch target.

use std::collections::HashMap;

use image::DynamicImage;

use super::Swatch;
use super::swatch::hsl;

/// Longest side of the sampled thumbnail.
const SAMPLE: u32 = 100;
/// Clusters considered as swatch candidates.
const CANDIDATES: usize = 64;

/// The seven swatches of `sanity.imagePalette`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct Palette {
    /// The most common colour cluster.
    pub dominant: Option<Swatch>,
    /// Saturated, mid lightness.
    pub vibrant: Option<Swatch>,
    /// Saturated, dark.
    pub dark_vibrant: Option<Swatch>,
    /// Saturated, light.
    pub light_vibrant: Option<Swatch>,
    /// Desaturated, mid lightness.
    pub muted: Option<Swatch>,
    /// Desaturated, dark.
    pub dark_muted: Option<Swatch>,
    /// Desaturated, light.
    pub light_muted: Option<Swatch>,
}

/// A swatch target: lightness and saturation ranges and ideals (node-vibrant defaults).
struct Target {
    light: (f64, f64, f64),
    sat: (f64, f64, f64),
}

const VIBRANT: Target = Target {
    light: (0.3, 0.5, 0.7),
    sat: (0.35, 1.0, 1.0),
};
const DARK_VIBRANT: Target = Target {
    light: (0.0, 0.26, 0.45),
    sat: (0.35, 1.0, 1.0),
};
const LIGHT_VIBRANT: Target = Target {
    light: (0.55, 0.74, 1.0),
    sat: (0.35, 1.0, 1.0),
};
const MUTED: Target = Target {
    light: (0.3, 0.5, 0.7),
    sat: (0.0, 0.3, 0.4),
};
const DARK_MUTED: Target = Target {
    light: (0.0, 0.26, 0.45),
    sat: (0.0, 0.3, 0.4),
};
const LIGHT_MUTED: Target = Target {
    light: (0.55, 0.74, 1.0),
    sat: (0.0, 0.3, 0.4),
};

#[derive(Debug, Clone, Copy)]
struct Cluster {
    rgb: [u8; 3],
    population: u32,
}

/// Computes the palette of `image`. Transparent and near-white pixels are
/// ignored, as in node-vibrant.
pub fn palette(image: &DynamicImage) -> Palette {
    let clusters = clusters(image);
    let Some(max_population) = clusters.iter().map(|c| c.population).max() else {
        return Palette::default();
    };
    let mut used = vec![false; clusters.len()];
    let mut pick = |target: &Target| {
        let best = clusters
            .iter()
            .enumerate()
            .filter(|(index, _)| !used.get(*index).copied().unwrap_or(true))
            .filter_map(|(index, cluster)| {
                score(*cluster, target, max_population).map(|score| (index, score))
            })
            .max_by(|a, b| a.1.total_cmp(&b.1))?;
        if let Some(slot) = used.get_mut(best.0) {
            *slot = true;
        }
        clusters
            .get(best.0)
            .map(|c| Swatch::new(c.rgb, c.population))
    };
    Palette {
        vibrant: pick(&VIBRANT),
        light_vibrant: pick(&LIGHT_VIBRANT),
        dark_vibrant: pick(&DARK_VIBRANT),
        muted: pick(&MUTED),
        light_muted: pick(&LIGHT_MUTED),
        dark_muted: pick(&DARK_MUTED),
        dominant: clusters.first().map(|c| Swatch::new(c.rgb, c.population)),
    }
}

fn score(cluster: Cluster, target: &Target, max_population: u32) -> Option<f64> {
    let (_, sat, light) = hsl(cluster.rgb);
    let in_range = |value: f64, (min, _, max): (f64, f64, f64)| value >= min && value <= max;
    if !in_range(light, target.light) || !in_range(sat, target.sat) {
        return None;
    }
    let closeness = |value: f64, ideal: f64| 1.0 - (value - ideal).abs();
    let population = f64::from(cluster.population) / f64::from(max_population);
    Some(
        closeness(sat, target.sat.1) * 3.0
            + closeness(light, target.light.1) * 6.5
            + population * 0.5,
    )
}

/// Colour clusters (5 bits per channel), most populous first.
fn clusters(image: &DynamicImage) -> Vec<Cluster> {
    let sample = image.thumbnail(SAMPLE, SAMPLE).to_rgba8();
    let mut buckets: HashMap<u16, ([u32; 3], u32)> = HashMap::new();
    for pixel in sample.pixels() {
        let [red, green, blue, alpha] = pixel.0;
        let near_white = red > 250 && green > 250 && blue > 250;
        if alpha < 125 || near_white {
            continue;
        }
        let key = (u16::from(red >> 3) << 10) | (u16::from(green >> 3) << 5) | u16::from(blue >> 3);
        let entry = buckets.entry(key).or_insert(([0; 3], 0));
        for (sum, channel) in entry.0.iter_mut().zip([red, green, blue]) {
            *sum += u32::from(channel);
        }
        entry.1 += 1;
    }
    // Clamped to 255, which the mean of byte channels never exceeds anyway.
    let mut clusters: Vec<Cluster> = buckets
        .into_iter()
        .map(|(_, (sums, count))| Cluster {
            rgb: sums.map(|sum| (sum / count.max(1)).min(255) as u8),
            population: count,
        })
        .collect();
    // Colour breaks population ties, so the order never depends on `HashMap` iteration.
    clusters.sort_by(|a, b| {
        b.population
            .cmp(&a.population)
            .then_with(|| a.rgb.cmp(&b.rgb))
    });
    clusters.truncate(CANDIDATES);
    clusters
}

#[cfg(test)]
mod tests {
    use image::{Rgb, RgbImage};

    use super::*;

    #[test]
    fn dominant_and_vibrant() {
        // Mostly dull grey-blue with a vivid red stripe.
        let image = RgbImage::from_fn(100, 100, |x, _| {
            if x < 20 {
                Rgb([230, 20, 20])
            } else {
                Rgb([90, 100, 110])
            }
        });
        let palette = palette(&DynamicImage::ImageRgb8(image));
        let dominant = palette.dominant.unwrap();
        assert_eq!(dominant.background, "#5a646e");
        assert_eq!(palette.vibrant.unwrap().background, "#e61414");
        assert!(palette.muted.is_some());
    }

    #[test]
    fn empty_for_fully_transparent() {
        let image = image::RgbaImage::new(10, 10);
        assert_eq!(
            palette(&DynamicImage::ImageRgba8(image)),
            Palette::default()
        );
    }
}
