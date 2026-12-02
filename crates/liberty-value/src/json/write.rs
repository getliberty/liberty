//! JSON text out, byte-identical to `JSON.stringify`: no whitespace,
//! insertion order, `JSON.stringify` number text, and the same escapes.

use std::convert::Infallible;

use crate::{NulCharacter, NumberText, Value};

impl Value {
    /// Appends this value's JSON text to `out`, as `JSON.stringify` writes
    /// it. O(size of the value); allocates only to grow `out`.
    pub fn write_json(&self, out: &mut Vec<u8>) {
        write(self, out);
    }

    /// This value's JSON text, as `JSON.stringify` writes it.
    pub fn to_json_string(&self) -> String {
        let mut out = String::new();
        write(self, &mut out);
        out
    }

    /// Like [`Self::to_json_string`], but fails on U+0000 in any key or
    /// string value. Checks only bytes the writer already needs to escape.
    pub fn to_json_string_without_nul(&self) -> Result<String, NulCharacter> {
        let mut out = String::new();
        encode(self, &mut out, &mut NumberText::new(), || Err(NulCharacter))?;
        Ok(out)
    }

    /// Fails on U+0000 in any key or string value, writing nothing: the
    /// same check as [`Self::to_json_string_without_nul`] (one writer),
    /// for a value that is not serialised here. O(size of the value).
    pub fn check_no_nul(&self) -> Result<(), NulCharacter> {
        encode(self, &mut Discard, &mut NumberText::new(), || {
            Err(NulCharacter)
        })
    }
}

/// Appends `text` as a JSON string literal to `out`, quoted and escaped as
/// `JSON.stringify` writes it (the one string writer). O(length).
pub fn write_json_string(out: &mut String, text: &str) {
    let Ok(()) = write_string(text, out, || Ok::<_, Infallible>(()));
}

/// The ordinary writer escapes NUL like any other control character.
/// The infallible policy lets the compiler erase all error branches.
fn write(value: &Value, out: &mut impl Sink) {
    let Ok(()) = encode(value, out, &mut NumberText::new(), || {
        Ok::<_, Infallible>(())
    });
}

/// Where text goes; both kinds of buffer take text without failing.
trait Sink {
    fn put(&mut self, text: &str);
    fn put_ascii(&mut self, byte: u8);
}

impl Sink for Vec<u8> {
    fn put(&mut self, text: &str) {
        self.extend_from_slice(text.as_bytes());
    }
    fn put_ascii(&mut self, byte: u8) {
        self.push(byte);
    }
}

/// A sink that keeps nothing, for [`Value::check_no_nul`].
struct Discard;

impl Sink for Discard {
    fn put(&mut self, _text: &str) {}
    fn put_ascii(&mut self, _byte: u8) {}
}

impl Sink for String {
    fn put(&mut self, text: &str) {
        self.push_str(text);
    }
    fn put_ascii(&mut self, byte: u8) {
        self.push(char::from(byte));
    }
}

fn encode<E>(
    value: &Value,
    out: &mut impl Sink,
    number: &mut NumberText,
    on_nul: impl Fn() -> Result<(), E> + Copy,
) -> Result<(), E> {
    match value {
        Value::Null => out.put("null"),
        Value::Bool(true) => out.put("true"),
        Value::Bool(false) => out.put("false"),
        Value::Number(n) => out.put(number.json(*n)),
        Value::String(text) => write_string(text, out, on_nul)?,
        Value::Array(items) => {
            out.put_ascii(b'[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.put_ascii(b',');
                }
                encode(item, out, number, on_nul)?;
            }
            out.put_ascii(b']');
        }
        Value::Object(object) => {
            out.put_ascii(b'{');
            for (i, (key, item)) in object.iter().enumerate() {
                if i > 0 {
                    out.put_ascii(b',');
                }
                write_string(key, out, on_nul)?;
                out.put_ascii(b':');
                encode(item, out, number, on_nul)?;
            }
            out.put_ascii(b'}');
        }
    }
    Ok(())
}

/// What a byte becomes inside a JSON string: 0 = itself, `u` = `\u00XX`,
/// anything else = backslash and that letter. Only ASCII bytes escape, so
/// the text between escapes is whole characters.
const ESCAPE: [u8; 256] = {
    let mut table = [0_u8; 256];
    let mut byte = 0;
    while byte < 0x20 {
        table[byte] = b'u';
        byte += 1;
    }
    table[0x08] = b'b';
    table[0x09] = b't';
    table[0x0A] = b'n';
    table[0x0C] = b'f';
    table[0x0D] = b'r';
    table[b'"' as usize] = b'"';
    table[b'\\' as usize] = b'\\';
    table
};

const HEX: &[u8; 16] = b"0123456789abcdef";

/// `text` quoted and escaped: each run of plain text is copied whole.
/// O(length), 8 bytes per step while no byte needs escaping.
fn write_string<E>(
    text: &str,
    out: &mut impl Sink,
    on_nul: impl Fn() -> Result<(), E>,
) -> Result<(), E> {
    out.put_ascii(b'"');
    let bytes = text.as_bytes();
    let mut plain = 0;
    while let Some(i) = next_escape(bytes, plain) {
        // `i` is the position of an ASCII byte: a character boundary.
        out.put(&text[plain..i]);
        let byte = bytes[i];
        let escape = ESCAPE[usize::from(byte)];
        out.put_ascii(b'\\');
        out.put_ascii(escape);
        if escape == b'u' {
            if byte == 0 {
                on_nul()?;
            }
            out.put("00");
            out.put_ascii(HEX[usize::from(byte >> 4)]);
            out.put_ascii(HEX[usize::from(byte & 0xF)]);
        }
        plain = i + 1;
    }
    out.put(&text[plain..]);
    out.put_ascii(b'"');
    Ok(())
}

/// The position of the first byte at or after `from` that [`ESCAPE`]
/// escapes. Word at a time (SWAR, as `memchr`'s `has_zero_byte`), the tail
/// by table. O(distance to the hit).
fn next_escape(bytes: &[u8], from: usize) -> Option<usize> {
    let rest = bytes.get(from..)?;
    let (words, tail) = rest.as_chunks::<8>();
    for (n, word) in words.iter().enumerate() {
        let hits = escape_bytes(u64::from_le_bytes(*word));
        if hits != 0 {
            // The lowest flag is exact; flags above it can be borrow noise.
            return Some(from + n * 8 + (hits.trailing_zeros() / 8) as usize);
        }
    }
    let scanned = from + words.len() * 8;
    tail.iter()
        .position(|&byte| ESCAPE[usize::from(byte)] != 0)
        .map(|i| scanned + i)
}

const fn splat(byte: u8) -> u64 {
    u64::from_ne_bytes([byte; 8])
}

/// The high bit of every byte of `word` below `0x20` or equal to `"` or
/// `\`; exact up to and including the lowest such byte.
const fn escape_bytes(word: u64) -> u64 {
    bytes_below(word, 0x20)
        | bytes_below(word ^ splat(b'"'), 1)
        | bytes_below(word ^ splat(b'\\'), 1)
}

/// The high bit of every byte of `word` below `bound` (at most `0x80`):
/// subtracting `bound` sets a byte's high bit when it is below the bound
/// and its own high bit was clear (`& !word`). Exact up to and including
/// the lowest such byte; its borrow can flag bytes above it (the
/// has-zero-byte trick of `memchr`, `src/arch/all/memchr.rs`).
const fn bytes_below(word: u64, bound: u8) -> u64 {
    word.wrapping_sub(splat(bound)) & !word & splat(0x80)
}

#[cfg(test)]
mod tests {
    use super::{ESCAPE, escape_bytes, splat};
    use crate::Value;

    /// The word scan and the table name the same bytes, at every position
    /// of a word, next to any other byte.
    #[test]
    fn word_scan_flags_exactly_the_table_bytes() {
        for byte in 0..=u8::MAX {
            for neighbour in 0..=u8::MAX {
                for position in 0..8 {
                    let mut word = splat(neighbour).to_le_bytes();
                    word[position] = byte;
                    let hits = escape_bytes(u64::from_le_bytes(word));
                    let first_flagged = (0..8).find(|i| hits >> (8 * i + 7) & 1 == 1);
                    let first_escaped = word.iter().position(|&b| ESCAPE[usize::from(b)] != 0);
                    assert_eq!(first_flagged, first_escaped, "{word:?}");
                }
            }
        }
    }

    #[test]
    fn escapes_like_json_stringify() {
        let text = Value::from("a\"b\\c\n\t\u{1}\u{1f}\u{7f}é🚀\u{2028}/");
        assert_eq!(
            text.to_json_string(),
            r#""a\"b\\c\n\t\u0001\u001f"#.to_owned() + "\u{7f}é🚀\u{2028}/\""
        );
    }

    #[test]
    fn writes_bytes_and_text_alike() {
        let value: Value = match r#"{"a":[1,2.5,"x",null,true,{}],"b":-0}"#.parse() {
            Ok(value) => value,
            Err(error) => unreachable!("{error}"),
        };
        let mut bytes = Vec::new();
        value.write_json(&mut bytes);
        assert_eq!(bytes, value.to_json_string().into_bytes());
        assert_eq!(
            value.to_json_string(),
            r#"{"a":[1,2.5,"x",null,true,{}],"b":0}"#
        );
    }
}
