//! Every limit test: each [`LimitExceeded`](liberty_groq::LimitExceeded)
//! variant triggers and never changes a successful result (`evaluation`),
//! bytes built and returned (SEC-1, `byte_budget`, `shared_text`),
//! compiling's folds (SEC-1, `compile`), work inside one call (SEC-15,
//! `per_call_work`) and limits under sharing (`sharing`). Generated queries
//! under tight limits stay with their generators in
//! `properties/sharing_limits.rs` and `properties/joins.rs`.

mod byte_budget;
mod compile;
mod evaluation;
mod per_call_work;
mod selectors;
mod shared_text;
mod sharing;
