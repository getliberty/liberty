//! Tag names of the reference: `exif-reader` 1.2.0 (npm), the table behind
//! both its `image` and `exif` groups, kept as data in `names.tsv` (header:
//! source and fetch date). The reference keys a tag it has no name for by its
//! decimal number: [`name`] returns `None` and the caller formats the number.
//! One home for tag naming.

use std::sync::LazyLock;

/// `(tag number, reference name)`, sorted by number (binary searched).
static NAMES: LazyLock<Vec<(u16, &'static str)>> = LazyLock::new(|| {
    include_str!("names.tsv")
        .lines()
        .filter(|line| !line.starts_with('#'))
        // `table_is_well_formed` guarantees every data line parses.
        .filter_map(parse_line)
        .collect()
});

fn parse_line(line: &'static str) -> Option<(u16, &'static str)> {
    let (number, name) = line.split_once('\t')?;
    let number = u16::from_str_radix(number.strip_prefix("0x")?, 16).ok()?;
    Some((number, name))
}

/// The reference's name for EXIF tag `number`, or `None` for an unknown tag.
///
/// O(log n) over a table parsed once, no allocation.
pub(super) fn name(number: u16) -> Option<&'static str> {
    let names = &*NAMES;
    names
        .binary_search_by_key(&number, |&(n, _)| n)
        .ok()
        .map(|i| names[i].1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_is_well_formed() {
        let data_lines = include_str!("names.tsv")
            .lines()
            .filter(|l| !l.starts_with('#'))
            .count();
        assert_eq!(NAMES.len(), data_lines, "every data line parses");
        assert!(NAMES.windows(2).all(|w| w[0].0 < w[1].0), "sorted, unique");
    }

    #[test]
    fn reference_names_differ_from_the_spec_names() {
        assert_eq!(name(0x8827), Some("ISO"));
        assert_eq!(name(0x0132), Some("ModifyDate"));
        assert_eq!(name(0x8769), Some("ExifOffset"));
        assert_eq!(name(0x8825), Some("GPSInfo"));
        assert_eq!(name(0xA405), Some("FocalLengthIn35mmFormat"));
        assert_eq!(name(0xFFF0), None);
    }
}
