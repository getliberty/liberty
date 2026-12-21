//! `column_text!`: the text a status-like column holds, both ways, for a
//! fieldless enum. The one place each spelling is written.
//!
//! - `column_text!(Type: Variant = "text", …)` gives `as_str` (as stored,
//!   and as the API answers it) and `from_text` (`None` for an unknown
//!   value), for a type that words its own error or serves several columns.
//! - `column_text!(Type, "table.column", Variant = "text", …)` adds
//!   `decode`: an unknown value is
//!   [`StoreError::InvalidStoredValue`](crate::StoreError) naming the column.

macro_rules! column_text {
    ($ty:ident: $($variant:ident = $text:literal),* $(,)?) => {
        impl $ty {
            /// The name as stored (and as the API answers it).
            pub const fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $text,)*
                }
            }

            pub(crate) fn from_text(text: &str) -> Option<Self> {
                match text {
                    $($text => Some(Self::$variant),)*
                    _ => None,
                }
            }
        }
    };
    ($ty:ident, $column:literal, $($variant:ident = $text:literal),* $(,)?) => {
        column_text!($ty: $($variant = $text),*);

        impl $ty {
            pub(crate) fn decode(text: String) -> Result<Self, crate::error::StoreError> {
                Self::from_text(&text).ok_or_else(|| crate::error::StoreError::InvalidStoredValue {
                    column: $column,
                    value: text,
                    reason: "unknown value".to_owned(),
                })
            }
        }
    };
}
