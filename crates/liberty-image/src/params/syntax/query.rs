//! [`TransformParams::query_pairs`]: the canonical query of a parameter
//! set, the inverse of `parse.rs`.
//!
//! Written field by field with its own `match` per value type, on purpose
//! not derived from the `image_params!` parse table: a key or value mix-up
//! in one of the two then shows up as a round-trip difference instead of
//! cancelling out. (A mix-up made the same way in both still round-trips;
//! only recorded CDN fixtures catch that.)
//!
//! The order is `@sanity/image-url`'s (`rect, bg, fp-x, fp-y, flip`, then
//! its mapping table), with `cs` (which that builder never writes) last, so
//! that a URL the builder produced is written back pair for pair.

use crate::encode::OutputFormat;

use crate::params::{
    ColorSpace, Crop, Decimal, Download, Fit, Flip, HorizontalEdge, Rect, Rgba, Rotation,
    TransformParams, VerticalEdge,
};

impl TransformParams {
    /// The parameters as decoded `(key, value)` pairs, in canonical order;
    /// a parameter at its default (absent, no flip, no rotation, …) is left out.
    pub fn query_pairs(&self) -> Vec<(&'static str, String)> {
        let mut pairs = Vec::new();
        let mut push = |key: &'static str, value: Option<String>| {
            if let Some(value) = value {
                pairs.push((key, value));
            }
        };
        push("rect", self.rect.map(rect));
        push("bg", self.background.map(color));
        push("fp-x", self.focal_x.map(decimal));
        push("fp-y", self.focal_y.map(decimal));
        push("flip", flip(self.flip));
        push("w", self.width.map(|n| n.to_string()));
        push("h", self.height.map(|n| n.to_string()));
        push("fm", self.format.map(|f| format(f).to_owned()));
        push("dl", self.download.as_ref().map(download));
        push("blur", self.blur.map(|n| n.to_string()));
        push("sharp", self.sharpen.map(|n| n.to_string()));
        push("invert", self.invert.then(|| "true".to_owned()));
        push("or", rotation(self.rotation));
        push("min-h", self.min_height.map(|n| n.to_string()));
        push("max-h", self.max_height.map(|n| n.to_string()));
        push("min-w", self.min_width.map(|n| n.to_string()));
        push("max-w", self.max_width.map(|n| n.to_string()));
        push("q", self.quality.map(|n| n.to_string()));
        push("fit", self.fit.map(|f| fit(f).to_owned()));
        push("crop", self.crop.map(crop));
        push("sat", self.saturation.map(|n| n.to_string()));
        push("auto", self.auto_format.then(|| "format".to_owned()));
        push("dpr", self.dpr.map(decimal));
        push("pad", self.pad.map(|n| n.to_string()));
        push("frame", self.frame.map(|n| n.to_string()));
        push("cs", self.color_space.map(|c| color_space(c).to_owned()));
        pairs
    }
}

fn rect(rect: Rect) -> String {
    let Rect {
        left,
        top,
        width,
        height,
    } = rect;
    format!("{left},{top},{width},{height}")
}

/// `rrggbb` when opaque, else `aarrggbb`; lowercase.
fn color(color: Rgba) -> String {
    let Rgba { r, g, b, a } = color;
    if a == u8::MAX {
        format!("{r:02x}{g:02x}{b:02x}")
    } else {
        format!("{a:02x}{r:02x}{g:02x}{b:02x}")
    }
}

/// Shortest decimal: `3`, `0.5`, `0.000001`.
fn decimal(value: Decimal) -> String {
    let (whole, fraction) = (
        value.micros() / Decimal::SCALE,
        value.micros() % Decimal::SCALE,
    );
    if fraction == 0 {
        return whole.to_string();
    }
    let digits = format!("{fraction:06}");
    format!("{whole}.{}", digits.trim_end_matches('0'))
}

fn flip(flip: Flip) -> Option<String> {
    match (flip.horizontal, flip.vertical) {
        (true, true) => Some("hv".to_owned()),
        (true, false) => Some("h".to_owned()),
        (false, true) => Some("v".to_owned()),
        (false, false) => None,
    }
}

fn format(format: OutputFormat) -> &'static str {
    match format {
        OutputFormat::Jpeg { progressive: false } => "jpg",
        OutputFormat::Jpeg { progressive: true } => "pjpg",
        OutputFormat::Png => "png",
        OutputFormat::Webp => "webp",
        OutputFormat::Avif => "avif",
        OutputFormat::Gif => "gif",
        OutputFormat::Json => "json",
    }
}

fn download(download: &Download) -> String {
    match download {
        Download::Original => String::new(),
        Download::Named(name) => name.clone(),
    }
}

fn rotation(rotation: Rotation) -> Option<String> {
    match rotation {
        Rotation::None => None,
        Rotation::Cw90 => Some("90".to_owned()),
        Rotation::Cw180 => Some("180".to_owned()),
        Rotation::Cw270 => Some("270".to_owned()),
    }
}

fn fit(fit: Fit) -> &'static str {
    match fit {
        Fit::Clip => "clip",
        Fit::Crop => "crop",
        Fit::Fill => "fill",
        Fit::FillMax => "fillmax",
        Fit::Max => "max",
        Fit::Scale => "scale",
        Fit::Min => "min",
    }
}

/// `center`, `focalpoint`, `entropy`, or the edges as `top,left`.
fn crop(crop: Crop) -> String {
    match crop {
        Crop::Center => "center".to_owned(),
        Crop::FocalPoint => "focalpoint".to_owned(),
        Crop::Entropy => "entropy".to_owned(),
        Crop::Edges {
            horizontal,
            vertical,
        } => {
            let vertical = vertical.map(|edge| match edge {
                VerticalEdge::Top => "top",
                VerticalEdge::Bottom => "bottom",
            });
            let horizontal = horizontal.map(|edge| match edge {
                HorizontalEdge::Left => "left",
                HorizontalEdge::Right => "right",
            });
            [vertical, horizontal]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(",")
        }
    }
}

fn color_space(space: ColorSpace) -> &'static str {
    match space {
        ColorSpace::Origin => "origin",
        ColorSpace::Srgb => "srgb",
        ColorSpace::BlackWhite => "b-w",
    }
}

#[cfg(test)]
mod tests {
    use crate::compat::CompatPolicy;
    use crate::params::TransformParams;

    fn round_trip(query: &str) -> String {
        let params = TransformParams::parse_with(query, &CompatPolicy::strict()).unwrap();
        params
            .query_pairs()
            .into_iter()
            .map(|(key, value)| format!("{key}={value}"))
            .collect::<Vec<_>>()
            .join("&")
    }

    #[test]
    fn every_parameter_is_written_back_as_read() {
        for query in [
            "",
            "rect=10,20,30,40&bg=bf1942&fp-x=0.25&fp-y=0.5&flip=hv&w=100&h=80&fm=png&dl=a.png",
            "blur=50&sharp=7&invert=true&or=90&min-h=150&max-h=300&min-w=100&max-w=200&q=50",
            "fit=crop&crop=top,left&sat=-100&auto=format&dpr=1.5&pad=40&frame=1&cs=srgb",
            "bg=80ff0000&fm=pjpg&dl=&or=270&fit=fillmax&crop=focalpoint&dpr=3&cs=b-w",
            "fp-x=0.000001&flip=h&crop=bottom",
            "flip=v&q=0&crop=right",
        ] {
            assert_eq!(round_trip(query), query);
        }
    }

    #[test]
    fn defaults_are_left_out() {
        assert_eq!(round_trip("or=0&invert=false&pad=0"), "");
    }

    #[test]
    fn values_are_written_in_one_spelling() {
        assert_eq!(
            round_trip("flip=vh&bg=F00&invert=1"),
            "bg=ff0000&flip=hv&invert=true"
        );
    }
}
