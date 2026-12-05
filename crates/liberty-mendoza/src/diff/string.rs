//! Reconstructing a string: keep the common prefix and suffix of the left
//! string (whole characters, measured in UTF-8 bytes) and write the middle.

use liberty_value::Value;

use super::differ::Differ;
use super::draft::Draft;
use super::request::Request;

impl<'a> Differ<'_, 'a> {
    /// Complexity: O(requests × string length), charged per 64 bytes.
    pub(super) fn reconstruct_string(&self, target: &'a str, requests: &mut [Request<'a>]) {
        for request in requests {
            let primary = self.left.entry(request.primary);
            let Value::String(source) = primary.value else {
                continue;
            };
            if !self.charge_bytes(source.len().min(target.len())) {
                return;
            }
            if source == target {
                // Unreachable unless digests collide: equal values are aliased.
                continue;
            }

            let mut patch = Vec::new();
            let mut size = 2;
            self.enter_blank(&mut patch, request.primary);

            let prefix = common_prefix(source, target);
            if prefix > 0 {
                patch.push(Draft::StringAppendSlice(0, prefix));
                size += 3;
            }

            let suffix = common_suffix(&source[prefix..], &target[prefix..]);
            let middle = &target[prefix..target.len() - suffix];
            if !middle.is_empty() {
                patch.push(Draft::StringAppendString(middle));
                size += 1 + middle.len();
            }

            if suffix > 0 {
                patch.push(Draft::StringAppendSlice(
                    source.len() - suffix,
                    source.len(),
                ));
                size += 3;
            }

            request.offer(patch, size, primary.key);
        }
    }
}

/// Byte length of the longest common prefix of whole characters.
fn common_prefix(a: &str, b: &str) -> usize {
    a.chars()
        .zip(b.chars())
        .take_while(|(x, y)| x == y)
        .map(|(x, _)| x.len_utf8())
        .sum()
}

/// Byte length of the longest common suffix of whole characters.
fn common_suffix(a: &str, b: &str) -> usize {
    a.chars()
        .rev()
        .zip(b.chars().rev())
        .take_while(|(x, y)| x == y)
        .map(|(x, _)| x.len_utf8())
        .sum()
}
