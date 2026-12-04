//! The scope chain: `@` and its parents `^`, `^.^`, … as a borrowed stack.
//! Nesting a scope allocates nothing.

use crate::value::Value;

/// One evaluation of a filter (`eval::join`): the predicate scopes of its
/// elements carry it, so a value that is the same for all of them (a
/// `NodeKind::Invariant`) is computed once per frame. Frames are numbered
/// per evaluation and never reused.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Frame(u64);

impl Frame {
    /// No filter evaluation: nothing is cached against it.
    pub(crate) const NONE: Self = Self(0);

    /// The frame after this one.
    pub(crate) const fn next(self) -> Self {
        Self(self.0.wrapping_add(1))
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Scope<'p> {
    pub(crate) this: &'p Value,
    pub(crate) parent: Option<&'p Scope<'p>>,
    /// The filter evaluation this is a predicate scope of, or
    /// [`Frame::NONE`].
    pub(crate) frame: Frame,
}

impl<'p> Scope<'p> {
    /// The outermost scope of an evaluation.
    pub(crate) const fn root(this: &'p Value) -> Self {
        Self {
            this,
            parent: None,
            frame: Frame::NONE,
        }
    }

    /// A scope whose `@` is `this` and whose `^` is `self`.
    pub(crate) fn nested<'c>(&'c self, this: &'c Value) -> Scope<'c> {
        self.framed(this, Frame::NONE)
    }

    /// [`Scope::nested`], as the predicate scope of the filter evaluation
    /// `frame`.
    pub(crate) fn framed<'c>(&'c self, this: &'c Value, frame: Frame) -> Scope<'c> {
        Scope {
            this,
            parent: Some(self),
            frame,
        }
    }

    /// The scope `n` levels up (`n = 0` is `self`); `None` past the root.
    pub(crate) fn ancestor(&self, n: u32) -> Option<&Scope<'p>> {
        let mut scope = self;
        for _ in 0..n {
            scope = scope.parent?;
        }
        Some(scope)
    }
}

#[cfg(test)]
mod tests {
    use super::{Frame, Scope};
    use crate::value::Value;

    #[test]
    fn walks_up_the_chain() {
        let (a, b, c) = (Value::from(1.0), Value::from(2.0), Value::from(3.0));
        let root = Scope::root(&a);
        let middle = root.nested(&b);
        let inner = middle.nested(&c);
        assert_eq!(inner.ancestor(0).map(|s| s.this), Some(&c));
        assert_eq!(inner.ancestor(1).map(|s| s.this), Some(&b));
        assert_eq!(inner.ancestor(2).map(|s| s.this), Some(&a));
        assert!(inner.ancestor(3).is_none());
    }

    #[test]
    fn only_framed_scopes_carry_a_frame() {
        let (a, b) = (Value::from(1.0), Value::from(2.0));
        let root = Scope::root(&a);
        let frame = Frame::NONE.next();
        assert_eq!(root.framed(&b, frame).frame, frame);
        assert_eq!(root.nested(&b).frame, Frame::NONE);
        assert_ne!(frame, Frame::NONE);
    }
}
