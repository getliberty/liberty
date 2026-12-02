//! Number text as JavaScript writes it, for `serde_json` output.

use std::io;

use serde_json::ser::Formatter;

use crate::NumberText;

/// A `serde_json` formatter that writes numbers as `JSON.stringify` does:
/// shortest round-trip digits (`ryu-js`), `1e+21` and `1e-7` style
/// exponents, `0` for `-0`, `null` for non-finite numbers. Strings are
/// escaped by `serde_json`, which escapes the same characters as
/// `JSON.stringify` (`"`, `\`, controls as `\n`-style or `\u001f`).
///
/// Use it to serialize response types that contain a [`crate::Value`]:
/// `value.serialize(&mut serde_json::Serializer::with_formatter(out, JsFormatter))`.
/// [`crate::Value::write_json`] gives the same bytes for a lone value.
#[derive(Clone, Copy, Debug, Default)]
pub struct JsFormatter;

impl Formatter for JsFormatter {
    fn write_f64<W: ?Sized + io::Write>(&mut self, writer: &mut W, value: f64) -> io::Result<()> {
        writer.write_all(NumberText::new().json(value).as_bytes())
    }

    fn write_f32<W: ?Sized + io::Write>(&mut self, writer: &mut W, value: f32) -> io::Result<()> {
        self.write_f64(writer, f64::from(value))
    }
}
