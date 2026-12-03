//! One home for the `<redacted>` `Debug` placeholder used by secret,
//! credential, token and digest types across every crate.

use std::fmt;

/// The `Debug` placeholder written in place of a secret, credential or
/// digest field (`"<redacted>"`).
pub const REDACTED: &str = "<redacted>";

/// Formats a secret wrapper type as `TypeName(<redacted>)`.
pub fn fmt_redacted(type_name: &str, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    write!(f, "{type_name}({REDACTED})")
}

/// Redacts an optional secret field for `Debug`: `Some("<redacted>")` or
/// `None`.
pub fn redacted_option<T>(value: Option<&T>) -> Option<&'static str> {
    value.map(|_| REDACTED)
}

/// Redacts a double-optional patch field (`absent` / `null` / `set`) for
/// `Debug`: `None`, `Some(None)`, or `Some(Some("<redacted>"))`.
pub fn redacted_patch<T>(value: Option<&Option<T>>) -> Option<Option<&'static str>> {
    value.map(|inner| redacted_option(inner.as_ref()))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct SecretBox;

    impl fmt::Debug for SecretBox {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            fmt_redacted("SecretBox", f)
        }
    }

    #[test]
    fn helpers_format_redacted_placeholders_without_exposing_values() {
        assert_eq!(REDACTED, "<redacted>");
        assert_eq!(format!("{SecretBox:?}"), "SecretBox(<redacted>)");
        assert_eq!(redacted_option(Some(&"top-secret")), Some("<redacted>"));
        assert_eq!(redacted_option::<&str>(None), None);
        assert_eq!(redacted_patch::<&str>(None), None);
        assert_eq!(redacted_patch::<&str>(Some(&None)), Some(None));
        assert_eq!(
            redacted_patch(Some(&Some("top-secret"))),
            Some(Some("<redacted>"))
        );
    }
}
