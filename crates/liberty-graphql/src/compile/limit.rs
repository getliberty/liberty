//! Measured sizes checked against [`GraphqlLimits`]: one check for every
//! limit, refusing with the error that names the measured size, the limit
//! and the setting that raises it.
//!
//! [`GraphqlLimits`]: liberty_core::GraphqlLimits

use crate::error::CompileError;

/// A limit of [`liberty_core::GraphqlLimits`] that compiling measures.
#[derive(Debug, Clone, Copy)]
pub(in crate::compile) enum Limit {
    /// Nesting depth (`max_depth`).
    Depth,
    /// Aliases (`max_aliases`).
    Aliases,
    /// Field selections, predicates or value nodes (`max_selections`).
    Selections,
}

impl Limit {
    /// Refuses `measured` past `max` with this limit's error.
    pub(in crate::compile) fn check(self, measured: usize, max: usize) -> Result<(), CompileError> {
        if measured <= max {
            return Ok(());
        }
        Err(match self {
            Self::Depth => CompileError::DepthExceeded {
                depth: measured,
                max,
            },
            Self::Aliases => CompileError::TooManyAliases {
                aliases: measured,
                max,
            },
            Self::Selections => CompileError::TooManySelections {
                selections: measured,
                max,
            },
        })
    }
}
