//! `column_text!`: the text a status-like column holds, both ways, for a
//! fieldless enum: `as_str` (as stored, and as the API answers it) and
//! `decode` (an unknown value is
//! [`StoreError::InvalidStoredValue`](crate::StoreError) naming the column).

macro_rules! column_text {
    ($ty:ident, $column:literal, $($variant:ident = $text:literal),*) => {
        impl $ty {
            /// The name as stored (and as the API answers it).
            pub const fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $text,)*
                }
            }

            pub(crate) fn decode(text: String) -> Result<Self, crate::error::StoreError> {
                match text.as_str() {
                    $($text => Ok(Self::$variant),)*
                    _ => Err(crate::error::StoreError::InvalidStoredValue {
                        column: $column,
                        value: text,
                        reason: "unknown value".to_owned(),
                    }),
                }
            }
        }
    };
}
