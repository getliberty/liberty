//! Palette swatches: colour, population and readable text colours.

/// One palette entry, as in `sanity.imagePaletteSwatch`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Swatch {
    /// The swatch colour, `#rrggbb`.
    pub background: String,
    /// Body text colour on `background` (`#fff` or `#000`, contrast ≥ 4.5).
    pub foreground: String,
    /// Number of sampled pixels in this colour cluster.
    pub population: u32,
    /// Title text colour on `background` (`#fff` or `#000`, contrast ≥ 3).
    pub title: String,
}

impl Swatch {
    /// A swatch for `rgb` with `population` pixels.
    pub(crate) fn new(rgb: [u8; 3], population: u32) -> Self {
        let [red, green, blue] = rgb;
        Self {
            background: format!("#{red:02x}{green:02x}{blue:02x}"),
            foreground: text_color(rgb, 4.5).to_owned(),
            population,
            title: text_color(rgb, 3.0).to_owned(),
        }
    }
}

/// HSL of an sRGB colour: hue (0–360), saturation and lightness (0–1).
pub(crate) fn hsl(rgb: [u8; 3]) -> (f64, f64, f64) {
    let [red, green, blue] = rgb.map(|c| f64::from(c) / 255.0);
    let max = red.max(green).max(blue);
    let min = red.min(green).min(blue);
    let lightness = f64::midpoint(max, min);
    let delta = max - min;
    if delta <= f64::EPSILON {
        return (0.0, 0.0, lightness);
    }
    let saturation = delta / (1.0 - (2.0 * lightness - 1.0).abs());
    let hue = if (max - red).abs() <= f64::EPSILON {
        60.0 * ((green - blue) / delta).rem_euclid(6.0)
    } else if (max - green).abs() <= f64::EPSILON {
        60.0 * ((blue - red) / delta + 2.0)
    } else {
        60.0 * ((red - green) / delta + 4.0)
    };
    (hue, saturation.min(1.0), lightness)
}

/// White text if it reaches `min_contrast` on `rgb`, black otherwise (as node-vibrant).
fn text_color(rgb: [u8; 3], min_contrast: f64) -> &'static str {
    let luminance = relative_luminance(rgb);
    let white_contrast = 1.05 / (luminance + 0.05);
    if white_contrast >= min_contrast {
        "#fff"
    } else {
        "#000"
    }
}

/// WCAG relative luminance.
fn relative_luminance(rgb: [u8; 3]) -> f64 {
    let [red, green, blue] = rgb.map(|c| {
        let c = f64::from(c) / 255.0;
        if c <= 0.039_28 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    });
    0.2126 * red + 0.7152 * green + 0.0722 * blue
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_and_text_colors() {
        let dark = Swatch::new([0x10, 0x20, 0x30], 5);
        assert_eq!(dark.background, "#102030");
        assert_eq!(
            (dark.foreground.as_str(), dark.title.as_str()),
            ("#fff", "#fff")
        );
        let light = Swatch::new([0xf0, 0xf0, 0xe0], 5);
        assert_eq!(
            (light.foreground.as_str(), light.title.as_str()),
            ("#000", "#000")
        );
    }

    #[test]
    fn hsl_of_primaries() {
        let (hue, sat, light) = hsl([255, 0, 0]);
        assert!((hue - 0.0).abs() < 1e-9 && (sat - 1.0).abs() < 1e-9 && (light - 0.5).abs() < 1e-9);
        let (hue, _, _) = hsl([0, 0, 255]);
        assert!((hue - 240.0).abs() < 1e-9);
        let (_, sat, light) = hsl([128, 128, 128]);
        assert!(sat.abs() < 1e-9 && (light - 0.502).abs() < 1e-3);
    }
}
