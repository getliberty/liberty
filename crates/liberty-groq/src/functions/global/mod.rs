//! Global functions (`count`, `coalesce`, `defined`, …), ported from groq-js
//! `src/evaluator/functions/global.ts` (03efc92) and GROQ spec §11.

mod func;
mod references;
mod round;

pub(crate) use func::{GlobalFunc, GlobalLib};
pub(crate) use references::{Recorder as ReferenceRecorder, has_reference};
