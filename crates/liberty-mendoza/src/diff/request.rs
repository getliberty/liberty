//! A reconstruction request: "with the input positioned at `context`, build
//! a patch that produces the target value", hinted to start from `primary`.
//! Every request keeps the smallest patch found so far.

use super::draft::Draft;

pub(super) struct Request<'a> {
    /// Left entry the input stack is at; `None` before the root is entered.
    pub(super) context: Option<usize>,
    /// Left entry, a child of `context`, that is likely similar to the target.
    pub(super) primary: usize,
    /// Size of the best patch so far (initially: of writing the value out).
    pub(super) size: usize,
    pub(super) patch: Option<Vec<Draft<'a>>>,
    /// Key of the left entry the best patch entered, if it was a field.
    pub(super) output_key: Option<&'a str>,
}

impl<'a> Request<'a> {
    pub(super) fn new(context: Option<usize>, primary: usize, size: usize) -> Self {
        Self {
            context,
            primary,
            size,
            patch: None,
            output_key: None,
        }
    }

    /// Keeps `patch` if it is strictly smaller than the best so far.
    pub(super) fn offer(
        &mut self,
        patch: Vec<Draft<'a>>,
        size: usize,
        output_key: Option<&'a str>,
    ) {
        if size < self.size {
            self.patch = Some(patch);
            self.size = size;
            self.output_key = output_key;
        }
    }
}
