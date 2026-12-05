//! Property tests of the hoisting rewrites (`lower::hoist`): generated
//! queries evaluate the same with sharing (`sharing`; under tight limits,
//! `sharing_limits`) and with the join index (`joins`) as without, and
//! with a scan's filter and slice pushed to the source (`pushdown`) as
//! without (seeds in `tests/proptest-regressions/properties/`).

mod cells;
mod joins;
mod pushdown;
mod sharing;
mod sharing_limits;
mod tight;
