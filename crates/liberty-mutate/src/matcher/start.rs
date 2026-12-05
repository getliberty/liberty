//! Where matching starts for one compiled path: the root matcher, built
//! once at compile time when it does not depend on the walk.

use std::borrow::Cow;

use crate::context::Context;
use crate::error::Fault;
use crate::matcher::descender::Descender;
use crate::matcher::engine::Matcher;
use crate::path::Path;

/// Where matching starts for one compiled path.
#[derive(Debug, Clone)]
pub(crate) enum Start {
    /// The root matcher, built once at compile time: no root descender is
    /// recursive, so it does not depend on the walk.
    Fixed(Matcher),
    /// Root descenders with a recursion, which [`Matcher::start`]
    /// registers with each walk's context.
    Walk(Vec<Descender>),
}

impl Start {
    /// Compiles where matching `path` starts.
    pub(crate) fn of(path: &Path) -> Result<Self, Fault> {
        let root = Descender::new(None, Some(path.expr().clone())).descend()?;
        Ok(if root.iter().any(Descender::is_recursive) {
            Self::Walk(root)
        } else {
            Self::Fixed(Matcher::fixed(root))
        })
    }

    /// The root matcher for one walk: borrowed when fixed, otherwise built
    /// against `ctx`.
    pub(crate) fn begin(&self, ctx: &mut Context) -> Result<Cow<'_, Matcher>, Fault> {
        match self {
            Self::Fixed(matcher) => Ok(Cow::Borrowed(matcher)),
            Self::Walk(root) => Matcher::start(root, ctx).map(Cow::Owned),
        }
    }
}
