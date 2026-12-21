//! Query pushdown: translating the part of a GROQ scan PostgreSQL can
//! answer into SQL. An accelerator, never a definition of semantics.

mod constraint_sql;
mod explain;
mod grant;
mod ident;
mod index_admin;
mod indexes;
mod literal;
mod order;
mod planner;
mod slice;
mod view;

pub use explain::{Coverage, Fallback, PlanMode, ScanExplain, ScanSummaries, ScanSummary};
pub(crate) use explain::{guarantee, is_descending};
pub(crate) use grant::push_access;
pub use indexes::{DocumentIndex, DocumentIndexes, InvalidDocumentIndex};
pub use order::{SortKeyIndex, SortKeyIndexes, index_ddl};
pub(crate) use planner::{Bind, Binds};
pub use planner::{PushdownPlanner, SqlPlan, SqlPlanner};
pub(crate) use view::CANDIDATE;
pub use view::ScanView;
