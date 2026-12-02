//! Strings and object keys: inline up to 23 bytes, one shared allocation
//! beyond. Every `_key`, `_type`, `_ref`, style and field name of a Sanity
//! document fits inline, so parsing them allocates nothing. `order`: the
//! JavaScript (UTF-16 code-unit) order of strings.

use std::borrow::Borrow;
use std::fmt;
use std::ops::Deref;

use smol_str::SmolStr;

mod order;

pub use order::{bytes_sort_like_utf16, compare_utf16};

/// An immutable string. Clone is O(1): a copy of 24 bytes, or a reference
/// count bump for strings longer than 23 bytes.
#[derive(Clone, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Str(SmolStr);

impl Str {
    /// A new string with the text of `text`.
    pub fn new(text: &str) -> Self {
        Self(SmolStr::new(text))
    }

    /// The text.
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }
}

impl Deref for Str {
    type Target = str;
    fn deref(&self) -> &str {
        self.0.as_str()
    }
}

impl AsRef<str> for Str {
    fn as_ref(&self) -> &str {
        self.0.as_str()
    }
}

/// Hashes and compares like `str`, so maps keyed by `Str` take `&str` keys.
impl Borrow<str> for Str {
    fn borrow(&self) -> &str {
        self.0.as_str()
    }
}

impl From<&str> for Str {
    fn from(text: &str) -> Self {
        Self::new(text)
    }
}

impl From<String> for Str {
    fn from(text: String) -> Self {
        Self(SmolStr::from(text))
    }
}

impl From<&String> for Str {
    fn from(text: &String) -> Self {
        Self::new(text)
    }
}

impl PartialEq<str> for Str {
    fn eq(&self, other: &str) -> bool {
        self.0.as_str() == other
    }
}

impl PartialEq<&str> for Str {
    fn eq(&self, other: &&str) -> bool {
        self.0.as_str() == *other
    }
}

impl fmt::Debug for Str {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self.0.as_str(), f)
    }
}

impl fmt::Display for Str {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0.as_str())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::Str;

    #[test]
    fn looks_up_by_str_in_a_map() {
        let map: HashMap<Str, u8> = [(Str::from("a long key that is not inline"), 1)].into();
        assert_eq!(map.get("a long key that is not inline"), Some(&1));
    }

    #[test]
    fn keeps_short_strings_inline_and_long_ones_shared() {
        let long = Str::from("x".repeat(40));
        let copy = long.clone();
        assert_eq!(long.as_str().as_ptr(), copy.as_str().as_ptr());
        assert_eq!(Str::from("short"), "short");
    }
}
