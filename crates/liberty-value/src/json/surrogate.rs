//! Finding a lone UTF-16 surrogate escape (`"\ud800"`), which `JSON.parse`
//! accepts but a Rust string cannot hold. `serde_json` rejects it with a
//! misleading message ("unexpected end of hex escape"); the parser runs
//! this scan only after a failed parse to name the real cause.

/// Where a lone surrogate escape starts: 1-based line and byte column, as
/// `serde_json` counts them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Position {
    pub(super) line: usize,
    pub(super) column: usize,
}

/// The first `\uD800`–`\uDFFF` escape inside a string that is not a high
/// surrogate directly followed by a low one. O(input). `None` also when the
/// text breaks off first (another syntax error is then the cause).
pub(super) fn find(json: &[u8]) -> Option<Position> {
    let mut in_string = false;
    let mut at = 0;
    while let Some(&byte) = json.get(at) {
        match byte {
            b'"' => in_string = !in_string,
            b'\\' if in_string => {
                if json.get(at + 1) == Some(&b'u') {
                    let unit = hex(json, at + 2)?;
                    if (0xD800..0xDC00).contains(&unit) && is_low(json, at + 6) {
                        at += 12;
                        continue;
                    }
                    if (0xD800..0xE000).contains(&unit) {
                        return Some(position(json, at));
                    }
                }
                at += 2;
                continue;
            }
            _ => {}
        }
        at += 1;
    }
    None
}

/// Whether `json[at..]` starts with a `\uDC00`–`\uDFFF` escape.
fn is_low(json: &[u8], at: usize) -> bool {
    json.get(at..at + 2) == Some(b"\\u")
        && hex(json, at + 2).is_some_and(|unit| (0xDC00..0xE000).contains(&unit))
}

/// The four hex digits at `json[at..]`.
fn hex(json: &[u8], at: usize) -> Option<u32> {
    let digits = std::str::from_utf8(json.get(at..at + 4)?).ok()?;
    u32::from_str_radix(digits, 16).ok()
}

/// The line and column of byte `at`. Runs once, on the error path.
fn position(json: &[u8], at: usize) -> Position {
    json[..at]
        .split(|&b| b == b'\n')
        .fold(Position { line: 0, column: 0 }, |p, line| Position {
            line: p.line + 1,
            column: line.len() + 1,
        })
}

#[cfg(test)]
mod tests {
    use super::{Position, find};

    #[test]
    fn finds_lone_high_and_low_surrogates() {
        assert_eq!(find(br#""\ud800""#), Some(Position { line: 1, column: 2 }));
        assert_eq!(
            find(b"[\n \"a\\udc00\"]"),
            Some(Position { line: 2, column: 4 })
        );
        assert_eq!(find(br#"["\ud800A"]"#).map(|p| p.column), Some(3));
    }

    #[test]
    fn skips_pairs_escaped_backslashes_and_text_outside_strings() {
        assert_eq!(find(br#""\ud83d\ude80""#), None);
        assert_eq!(find(br#""\\ud800""#), None);
        assert_eq!(find(br#"{"a": 1} \ud800"#), None);
        assert_eq!(find(br#""\u12"#), None);
    }
}
