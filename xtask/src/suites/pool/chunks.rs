//! Data-parallel map for the bulk work around the cases (parsing and
//! converting a dataset): rayon's work-stealing map on a pool of `jobs`
//! threads, results in input order. No watchdog: this is plain CPU work
//! over trusted input.

use anyhow::Context as _;
use rayon::iter::{IntoParallelIterator as _, ParallelIterator as _};

use crate::suites::Jobs;

/// Below this many items, a pool costs more than it saves.
const MIN_PARALLEL: usize = 1024;

/// `f` over `items` on up to `jobs` threads, in input order. `O(n)` work,
/// `O(n / jobs)` wall time; on the calling thread when there are too few
/// items. A panic in `f` is re-raised on the caller; a pool that cannot
/// start is an error.
pub fn map_parallel<T, U, F>(items: Vec<T>, jobs: Jobs, f: F) -> anyhow::Result<Vec<U>>
where
    T: Send,
    U: Send,
    F: Fn(T) -> U + Sync + Send,
{
    if jobs.get() == 1 || items.len() < MIN_PARALLEL {
        return Ok(items.into_iter().map(f).collect());
    }
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(jobs.get())
        .build()
        .with_context(|| format!("starting a pool of {} threads", jobs.get()))?;
    Ok(pool.install(|| items.into_par_iter().map(f).collect()))
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroUsize;

    use super::map_parallel;
    use crate::suites::Jobs;

    #[test]
    fn keeps_input_order_across_threads() {
        let jobs = Jobs::new(NonZeroUsize::new(4).unwrap());
        let items: Vec<u32> = (0..10_000).collect();
        let doubled = map_parallel(items, jobs, |n| n * 2).unwrap();
        assert_eq!(doubled, (0..10_000).map(|n| n * 2).collect::<Vec<u32>>());
        assert_eq!(
            map_parallel(Vec::<u8>::new(), jobs, |n| n).unwrap(),
            Vec::<u8>::new()
        );
    }
}
