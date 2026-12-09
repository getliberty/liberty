//! [`lock`]: the crate's one way to take a `Mutex` (lookup caches, the
//! failure throttle's state); [`read`] and [`write`] the same for a
//! `RwLock` (the followed access generations). Human review: auth.

use std::sync::{Mutex, MutexGuard, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};

/// Locks `mutex`, recovering it if a holder panicked. Safe for every mutex
/// in this crate: each guards a cache or throttle table changed by single
/// complete map operations, so a panic while holding it leaves the table
/// consistent, and refusing every later request over one panic would turn
/// a bug into a lasting outage of authentication.
pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Reads `lock`, recovering it if a writer panicked (the same reasoning as
/// [`lock`]: its holders change the table by complete map operations).
pub(crate) fn read<T>(lock: &RwLock<T>) -> RwLockReadGuard<'_, T> {
    lock.read().unwrap_or_else(PoisonError::into_inner)
}

/// Writes `lock`, recovering it as [`read`] does.
pub(crate) fn write<T>(lock: &RwLock<T>) -> RwLockWriteGuard<'_, T> {
    lock.write().unwrap_or_else(PoisonError::into_inner)
}
