//! `Accept` header matching for `auto=format`.

/// Whether an `Accept` header explicitly accepts `media_type` (q > 0).
///
/// Wildcards (`image/*`, `*/*`) do not count: browsers that support WebP or
/// AVIF list them by name, and wildcard-only clients (curl, old browsers)
/// must keep getting the source format.
pub fn accepts(accept: &str, media_type: &str) -> bool {
    accept.split(',').any(|range| {
        let mut parts = range.split(';');
        let name = parts.next().unwrap_or_default().trim();
        name.eq_ignore_ascii_case(media_type) && parts.all(|param| !is_zero_quality(param))
    })
}

fn is_zero_quality(param: &str) -> bool {
    let Some((key, value)) = param.split_once('=') else {
        return false;
    };
    if !key.trim().eq_ignore_ascii_case("q") {
        return false;
    }
    let value = value.trim();
    value.starts_with('0') && value.bytes().all(|b| b == b'0' || b == b'.')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_explicit_types_only() {
        let chrome = "image/avif,image/webp,image/apng,image/svg+xml,image/*,*/*;q=0.8";
        assert!(accepts(chrome, "image/webp"));
        assert!(accepts(chrome, "image/avif"));
        assert!(!accepts("image/*,*/*", "image/webp"));
        assert!(!accepts("", "image/webp"));
    }

    #[test]
    fn honours_zero_quality_and_case() {
        assert!(!accepts("image/webp;q=0", "image/webp"));
        assert!(!accepts("image/webp; q=0.000", "image/webp"));
        assert!(accepts("Image/WebP; q=0.5", "image/webp"));
        assert!(accepts("image/webp;q=0.01", "image/webp"));
    }
}
