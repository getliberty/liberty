//! Byte offset to line number, by binary search over the line starts
//! (`O(log lines)` per lookup, built once per file in `O(bytes)`).

use anyhow::Context as _;

/// The start offset of every line of a text, with its 1-based number
/// (checked to fit a `u32` once, when the index is built).
#[derive(Debug)]
pub(crate) struct LineIndex {
    starts: Vec<(usize, u32)>,
}

impl LineIndex {
    /// The index of `text`; fails when its line count does not fit a `u32`
    /// (the type of [`crate::tidy::Finding::line`]).
    pub(crate) fn new(text: &str) -> anyhow::Result<Self> {
        let starts = std::iter::once(0)
            .chain(text.match_indices('\n').map(|(at, _)| at + 1))
            .enumerate()
            .map(|(index, start)| Ok((start, u32::try_from(index + 1)?)))
            .collect::<Result<Vec<_>, std::num::TryFromIntError>>()
            .context("a file with more than u32::MAX lines")?;
        Ok(Self { starts })
    }

    /// The byte range of line `line` (1-based, its newline included) in a
    /// text of `len` bytes.
    pub(crate) fn range(&self, line: u32, len: usize) -> Option<std::ops::Range<usize>> {
        let at = usize::try_from(line.checked_sub(1)?).ok()?;
        let (start, _) = *self.starts.get(at)?;
        let end = self.starts.get(at + 1).map_or(len, |(start, _)| *start);
        (start < len || at == 0).then_some(start..end)
    }

    /// The 1-based line holding byte `at`.
    pub(crate) fn line_of(&self, at: usize) -> u32 {
        // Line 1 starts at 0, so at least one start is `<= at`.
        let index = self.starts.partition_point(|&(start, _)| start <= at);
        self.starts
            .get(index.saturating_sub(1))
            .map_or(1, |&(_, line)| line)
    }
}

#[cfg(test)]
mod tests {
    use super::LineIndex;

    #[test]
    fn maps_offsets_to_lines() {
        let index = LineIndex::new("ab\ncd\n\ne").unwrap();
        let lines: Vec<u32> = [0, 2, 3, 6, 7].map(|at| index.line_of(at)).into();
        assert_eq!(lines, [1, 1, 2, 3, 4]);
    }
}
