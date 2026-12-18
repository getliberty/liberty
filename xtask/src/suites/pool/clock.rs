//! The calling thread's CPU time: the clock a case's budget is judged on.
//! Unlike wall time it does not grow while the thread waits for a core, so
//! the verdict does not depend on the machine's load or on `--jobs`.

use std::time::Duration;

/// The CPU time the calling thread has used so far
/// (`clock_gettime(CLOCK_THREAD_CPUTIME_ID)`, POSIX; macOS and Linux).
pub(super) fn thread_cpu() -> Result<Duration, String> {
    let now = rustix::time::clock_gettime(rustix::time::ClockId::ThreadCPUTime);
    let secs = u64::try_from(now.tv_sec)
        .map_err(|e| format!("the thread CPU clock read {} s: {e}", now.tv_sec))?;
    let nanos = u32::try_from(now.tv_nsec)
        .map_err(|e| format!("the thread CPU clock read {} ns: {e}", now.tv_nsec))?;
    Ok(Duration::new(secs, nanos))
}
