//! Output format selection from `fm`, `auto=format` and `Accept`.

use crate::params::TransformParams;

use super::{OutputFormat, SourceFormat, accepts};

/// Server-side policy for format negotiation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct FormatPolicy {
    /// Offer AVIF to `auto=format` clients that accept it. Off by default:
    /// AVIF encoding is an order of magnitude slower than WebP.
    pub avif: bool,
}

/// The chosen format and whether the choice depends on `Accept`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FormatChoice {
    /// The output format.
    pub format: OutputFormat,
    /// Set when `auto=format` consulted `Accept`: responses need `Vary: Accept`.
    pub varies_on_accept: bool,
}

/// Picks the output format for a request.
pub fn select_format(
    params: &TransformParams,
    source: SourceFormat,
    has_alpha: bool,
    accept: Option<&str>,
    policy: FormatPolicy,
) -> FormatChoice {
    if let Some(format) = params.format {
        return FormatChoice {
            format,
            varies_on_accept: false,
        };
    }
    let natural = OutputFormat::natural(source, has_alpha);
    if !params.auto_format {
        return FormatChoice {
            format: natural,
            varies_on_accept: false,
        };
    }
    let accept = accept.unwrap_or_default();
    let format = if policy.avif && accepts(accept, OutputFormat::Avif.content_type()) {
        OutputFormat::Avif
    } else if accepts(accept, OutputFormat::Webp.content_type()) {
        OutputFormat::Webp
    } else {
        natural
    };
    FormatChoice {
        format,
        varies_on_accept: true,
    }
}
