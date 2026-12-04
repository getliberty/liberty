//! Tokens split and case-folded the way groq-js does it.

use std::ops::ControlFlow;

/// `.`, kept in patterns (any one code unit) and removed next to words.
pub(super) const DOT: u16 = 0x2E;

/// Borrowed subject token. Each ASCII byte is exactly one UTF-16 code unit.
#[derive(Clone, Copy)]
pub(crate) enum Token<'a> {
    Ascii(&'a [u8]),
    Folded(&'a [u16]),
}

impl Token<'_> {
    /// Folded UTF-16 unit at `index`, in constant time even when backtracking.
    pub(super) fn unit(self, index: usize) -> Option<u16> {
        match self {
            Self::Ascii(bytes) => bytes.get(index).map(|b| u16::from(b.to_ascii_uppercase())),
            Self::Folded(units) => units.get(index).copied(),
        }
    }
}

/// Streams subject tokens until the visitor breaks. O(bytes) scanning,
/// O(1) space for undotted ASCII, otherwise O(longest token) scratch.
pub(crate) fn for_each_token<B>(
    text: &str,
    buffer: &mut Vec<u16>,
    mut visit: impl FnMut(Token<'_>) -> ControlFlow<B>,
) -> ControlFlow<B> {
    if text.is_ascii() && !text.as_bytes().contains(&b'.') {
        return text
            .as_bytes()
            .split(|&b| is_ascii_separator(b, false))
            .filter(|t| !t.is_empty())
            .try_for_each(|t| visit(Token::Ascii(t)));
    }
    scan(text, false, buffer, |t| visit(Token::Folded(t)))
}

/// Splits `text` into case-folded segments, removing edge dots (the
/// JavaScript `/(\b\.+|\.+\b)/g` replacement) on the fly.
pub(super) fn scan<B>(
    text: &str,
    keep_star: bool,
    buffer: &mut Vec<u16>,
    visit: impl FnMut(&[u16]) -> ControlFlow<B>,
) -> ControlFlow<B> {
    buffer.clear();
    if text.is_ascii() {
        scan_ascii(text.as_bytes(), keep_star, buffer, visit)
    } else {
        scan_chars(text, keep_star, buffer, visit)
    }
}

/// [`scan`] for any text, a character at a time.
fn scan_chars<B>(
    text: &str,
    keep_star: bool,
    buffer: &mut Vec<u16>,
    mut visit: impl FnMut(&[u16]) -> ControlFlow<B>,
) -> ControlFlow<B> {
    let mut chars = text.chars().peekable();
    let mut after_word = false;
    while let Some(c) = chars.next() {
        if c == '.' {
            let mut run = 1;
            while chars.next_if_eq(&'.').is_some() {
                run += 1;
            }
            let before_word = chars.peek().is_some_and(|&c| is_word_char(c));
            if !(after_word || before_word) {
                buffer.extend(std::iter::repeat_n(DOT, run));
            }
            after_word = false;
            continue;
        }
        after_word = is_word_char(c);
        if let Ok(byte) = u8::try_from(c)
            && byte.is_ascii()
        {
            if is_ascii_separator(byte, keep_star) {
                flush(buffer, &mut visit)?;
            } else {
                buffer.push(u16::from(byte.to_ascii_uppercase()));
            }
            continue;
        }
        let mut units = [0; 2];
        let units = c.encode_utf16(&mut units);
        if let [unit] = units
            && is_js_whitespace(*unit)
        {
            flush(buffer, &mut visit)?;
            continue;
        }
        buffer.extend(units.iter().map(|&unit| fold_case(unit)));
    }
    flush(buffer, &mut visit)
}

/// [`scan`] for ASCII-only text: the same rules over bytes.
fn scan_ascii<B>(
    bytes: &[u8],
    keep_star: bool,
    buffer: &mut Vec<u16>,
    mut visit: impl FnMut(&[u16]) -> ControlFlow<B>,
) -> ControlFlow<B> {
    let is_word = |byte: &u8| byte.is_ascii_alphanumeric() || *byte == b'_';
    let mut i = 0;
    while let Some(&byte) = bytes.get(i) {
        if byte == b'.' {
            let end = bytes[i..]
                .iter()
                .position(|&b| b != b'.')
                .map_or(bytes.len(), |run| i + run);
            let after_word = i > 0 && bytes.get(i - 1).is_some_and(is_word);
            let before_word = bytes.get(end).is_some_and(is_word);
            if !(after_word || before_word) {
                buffer.extend(std::iter::repeat_n(DOT, end - i));
            }
            i = end;
            continue;
        }
        if is_ascii_separator(byte, keep_star) {
            flush(buffer, &mut visit)?;
        } else {
            buffer.push(u16::from(byte.to_ascii_uppercase()));
        }
        i += 1;
    }
    flush(buffer, &mut visit)
}

fn flush<B>(
    buffer: &mut Vec<u16>,
    visit: &mut impl FnMut(&[u16]) -> ControlFlow<B>,
) -> ControlFlow<B> {
    if buffer.is_empty() {
        return ControlFlow::Continue(());
    }
    let flow = visit(buffer);
    buffer.clear();
    flow
}

fn is_word_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// ASCII separators other than `*`, as a lookup table.
const ASCII_SEPARATORS: [bool; 128] = {
    let mut table = [false; 128];
    let separators = b"\t\n\x0B\x0C\r !@#$%^&(),\\/?\";:{}|[]+<>-";
    let mut i = 0;
    while i < separators.len() {
        table[separators[i] as usize] = true;
        i += 1;
    }
    table
};

fn is_ascii_separator(byte: u8, keep_star: bool) -> bool {
    if byte == b'*' {
        return !keep_star;
    }
    ASCII_SEPARATORS
        .get(usize::from(byte))
        .copied()
        .unwrap_or(false)
}

/// JavaScript's `\s` outside ASCII: `WhiteSpace` and `LineTerminator`.
fn is_js_whitespace(unit: u16) -> bool {
    matches!(
        unit,
        0xA0 | 0x1680 | 0x2000..=0x200A | 0x2028 | 0x2029 | 0x202F | 0x205F | 0x3000 | 0xFEFF
    )
}

/// Case folding of JavaScript's non-Unicode case-insensitive regular
/// expressions (ECMAScript `Canonicalize`): the single-unit upper case, unless
/// that would map a non-ASCII unit into ASCII.
fn fold_case(unit: u16) -> u16 {
    if let Ok(byte) = u8::try_from(unit)
        && byte.is_ascii()
    {
        return u16::from(byte.to_ascii_uppercase());
    }
    let Some(c) = char::from_u32(u32::from(unit)) else {
        return unit;
    };
    let mut upper = c.to_uppercase();
    match (upper.next(), upper.next()) {
        // Only a single uppercase code unit above ASCII is a fold; one
        // outside the BMP keeps the original unit.
        (Some(u), None) => match u32::from(u) {
            #[expect(clippy::cast_possible_truncation, reason = "checked to fit a u16")]
            folded @ 128..=0xFFFF => folded as u16,
            _ => unit,
        },
        _ => unit,
    }
}

#[cfg(test)]
mod tests {
    use std::ops::ControlFlow;

    use std::convert::Infallible;

    use super::{fold_case, for_each_token, scan_ascii, scan_chars};

    fn tokens(text: &str) -> Vec<String> {
        let mut out = Vec::new();
        let ControlFlow::Continue(()) = for_each_token(text, &mut Vec::new(), |t| {
            let units: Vec<_> = (0..).map_while(|i| t.unit(i)).collect();
            out.push(String::from_utf16_lossy(&units));
            ControlFlow::<Infallible>::Continue(())
        });
        out
    }

    #[test]
    fn tokenizes_like_groq_js() {
        assert_eq!(
            tokens("hello world FOO-bar ding.dong A.B.C.s! посчастливится!"),
            [
                "HELLO",
                "WORLD",
                "FOO",
                "BAR",
                "DINGDONG",
                "ABCS",
                "ПОСЧАСТЛИВИТСЯ"
            ]
        );
        assert_eq!(tokens(""), Vec::<String>::new());
        assert_eq!(tokens("  !! "), Vec::<String>::new());
        assert_eq!(tokens("a*b"), ["A", "B"]);
        assert_eq!(
            tokens("tab\tnbsp\u{a0}bom\u{feff}x"),
            ["TAB", "NBSP", "BOM", "X"]
        );
        assert_eq!(tokens("it's=ok~"), ["IT'S=OK~"]);
    }

    #[test]
    fn strips_only_dots_next_to_ascii_word_characters() {
        assert_eq!(tokens("a.b"), ["AB"]);
        assert_eq!(tokens("...a"), ["A"]);
        assert_eq!(tokens("a..."), ["A"]);
        assert_eq!(tokens(" ... "), ["..."]);
        assert_eq!(tokens("ü.ü"), ["Ü.Ü"]);
        assert_eq!(tokens("é..!"), ["É.."]);
    }

    #[test]
    fn case_folding_follows_javascript() {
        assert_eq!(fold_case(u16::from(b'a')), u16::from(b'A'));
        assert_eq!(fold_case(0x00DF), 0x00DF); // ß uppercases to two units
        assert_eq!(fold_case(0x017F), 0x017F); // ſ would fold into ASCII
        assert_eq!(fold_case(0x0131), 0x0131); // ı would fold into ASCII
        assert_eq!(fold_case(0x0431), 0x0411); // б → Б
        assert_eq!(fold_case(0x00E9), 0x00C9); // é → É
        assert_eq!(fold_case(0xD83D), 0xD83D); // lone surrogate
    }

    #[test]
    fn ascii_fast_path_agrees_with_the_general_scanner() {
        let collect = |ascii: bool, text: &str, keep_star: bool| {
            let mut out = Vec::new();
            let visit = |t: &[u16]| {
                out.push(t.to_vec());
                ControlFlow::<Infallible>::Continue(())
            };
            let ControlFlow::Continue(()) = if ascii {
                scan_ascii(text.as_bytes(), keep_star, &mut Vec::new(), visit)
            } else {
                scan_chars(text, keep_star, &mut Vec::new(), visit)
            };
            out
        };
        let alphabet = ['a', 'Z', '_', '.', '*', ' ', '-', '!', '\t', '\'', '9'];
        let mut texts = vec![String::new()];
        for _ in 0..4 {
            let longer: Vec<String> = texts
                .iter()
                .flat_map(|t| alphabet.iter().map(move |c| format!("{t}{c}")))
                .collect();
            texts.extend(longer);
        }
        for text in &texts {
            let expected: Vec<_> = collect(false, text, false)
                .iter()
                .map(|t| String::from_utf16_lossy(t))
                .collect();
            assert_eq!(tokens(text), expected, "{text:?}");
            for keep_star in [false, true] {
                assert_eq!(
                    collect(true, text, keep_star),
                    collect(false, text, keep_star),
                    "{text:?}"
                );
            }
        }
    }

    #[test]
    fn visitors_can_stop_early() {
        let mut seen = 0;
        let flow = for_each_token("a b c", &mut Vec::new(), |_| {
            seen += 1;
            ControlFlow::Break(())
        });
        assert_eq!((seen, flow), (1, ControlFlow::Break(())));
    }
}
