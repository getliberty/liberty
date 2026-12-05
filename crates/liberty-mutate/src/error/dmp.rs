//! Why a `diffMatchPatch` patch string does not parse.

/// Why a `diffMatchPatch` patch string does not parse.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DmpError {
    /// A hunk header is not `@@ -a,b +c,d @@`.
    #[error("invalid patch string: {line}")]
    Header {
        /// The line.
        line: String,
    },
    /// A hunk line starts with something other than `-`, `+` or space.
    #[error("invalid patch mode {mode:?} in: {line}")]
    Mode {
        /// The first character.
        mode: char,
        /// The line.
        line: String,
    },
    /// A `%XX` escape is malformed, as `decodeURI` sees it.
    #[error("illegal escape in {text:?}")]
    Escape {
        /// The escaped text.
        text: String,
    },
    /// The escapes decode to bytes that are not UTF-8.
    #[error("illegal escape in {text:?}: {source}")]
    Utf8 {
        /// The escaped text.
        text: String,
        /// Why.
        #[source]
        source: std::str::Utf8Error,
    },
}
