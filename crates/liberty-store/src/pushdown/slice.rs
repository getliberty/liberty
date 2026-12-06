//! `Slice` → `LIMIT`/`OFFSET`, only when the whole filter and order are
//! exact (task R2; the planner checks both before calling [`limit`]).

use liberty_groq::Slice;

use super::planner::{Bind, Binds};

/// ` LIMIT $a OFFSET $b` for `slice` (an empty or inverted slice is
/// `LIMIT 0`); `None` when a bound does not fit PostgreSQL's `bigint`.
pub(crate) fn limit(slice: Slice, binds: &mut Binds) -> Option<String> {
    let count = i64::try_from(slice.end.saturating_sub(slice.start)).ok()?;
    let offset = i64::try_from(slice.start).ok()?;
    let count = binds.push(Bind::BigInt(count));
    let offset = binds.push(Bind::BigInt(offset));
    Some(format!(" LIMIT {count}::int8 OFFSET {offset}::int8"))
}

#[cfg(test)]
mod tests {
    use liberty_groq::Slice;

    use super::limit;
    use crate::pushdown::planner::{Bind, Binds};

    #[test]
    fn binds_count_and_offset() {
        let mut binds = Binds::default();
        let sql = limit(Slice { start: 10, end: 30 }, &mut binds);
        assert_eq!(sql.as_deref(), Some(" LIMIT $1::int8 OFFSET $2::int8"));
        let mut expected = Binds::default();
        expected.push(Bind::BigInt(20));
        expected.push(Bind::BigInt(10));
        assert_eq!(binds, expected);
        let mut binds = Binds::default();
        assert!(limit(Slice { start: 5, end: 2 }, &mut binds).is_some());
        assert_eq!(binds.len(), 2);
    }
}
