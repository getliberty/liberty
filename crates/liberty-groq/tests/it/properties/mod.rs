//! Property tests of the hoisting rewrites (`lower::hoist`): generated
//! queries evaluate the same with sharing (`sharing`; under tight limits,
//! `sharing_limits`) and with the join index (`joins`) as without, and
//! with a scan's filter and slice pushed to the source (`pushdown`) as
//! without, and a window of an `order()` is that part of the whole
//! (`ordering`) (seeds in `tests/proptest-regressions/properties/`).

mod cells;
mod joins;
mod ordering;
mod pushdown;
mod sharing;
mod sharing_limits;
mod tight;
