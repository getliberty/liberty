//! Object attribute names.

use std::borrow::Borrow;
use std::fmt;
use std::sync::Arc;

/// The name of an object attribute.
///
/// Cheap to clone. Hashes and compares exactly like the `str` it holds, so an
/// [`Object`](super::Object) can be looked up with a plain `&str`. A newtype so
/// that interning can be added later without touching callers.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Key(Arc<str>);

impl Key {
    /// The attribute name as text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Borrow<str> for Key {
    fn borrow(&self) -> &str {
        &self.0
    }
}

impl From<&str> for Key {
    fn from(name: &str) -> Self {
        Self(Arc::from(name))
    }
}

impl From<String> for Key {
    fn from(name: String) -> Self {
        Self(Arc::from(name))
    }
}

impl From<Arc<str>> for Key {
    fn from(name: Arc<str>) -> Self {
        Self(name)
    }
}

impl fmt::Debug for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&*self.0, f)
    }
}

impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::Key;
    use indexmap::IndexMap;

    #[test]
    fn looks_up_by_str() {
        let mut map = IndexMap::new();
        map.insert(Key::from("title"), 1);
        assert_eq!(map.get("title"), Some(&1));
        assert_eq!(map.get("other"), None);
    }

    #[test]
    fn displays_and_debugs_as_text() {
        let key = Key::from(String::from("a b"));
        assert_eq!(key.to_string(), "a b");
        assert_eq!(format!("{key:?}"), "\"a b\"");
        assert_eq!(key.as_str(), "a b");
    }
}
