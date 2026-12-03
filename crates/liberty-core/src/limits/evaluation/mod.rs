//! What one GROQ evaluation may use: parse, evaluation and patch budgets
//! (`query.rs`), how query memory is split per evaluation (`memory.rs`),
//! the stored rows it may read (`scan.rs`), and the compiled queries a
//! server keeps for reuse (`query_cache.rs`).

mod memory;
mod query;
mod query_cache;
mod scan;

pub use memory::{EvaluationMemory, QueryMemory};
pub use query::{GroqGrammar, PatchLimits, QueryLimits};
pub use query_cache::QueryCacheLimits;
pub use scan::ScanLimits;
