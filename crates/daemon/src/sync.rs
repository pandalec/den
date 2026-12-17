//! Lock helpers.

use std::collections::HashSet;
use std::sync::{Mutex, MutexGuard, PoisonError};

/// Locking that survives a poisoned mutex.
///
/// A panic in one request task must not make every later request panic on
/// the same lock: the guarded data here (caches, maps, counters) stays usable
/// after a task died, so the poison flag is ignored.
pub trait LockExt<T> {
    fn lock_or_recover(&self) -> MutexGuard<'_, T>;
}

impl<T> LockExt<T> for Mutex<T> {
    fn lock_or_recover(&self) -> MutexGuard<'_, T> {
        self.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// A marker in a busy set, held while the work it marks is in flight. A
/// request future that is dropped (the client hung up) unmarks on the way
/// out, so the next request does not see work that never happened.
pub struct Marked<'a> {
    set: &'a Mutex<HashSet<String>>,
    key: String,
}

impl Drop for Marked<'_> {
    fn drop(&mut self) {
        self.set.lock_or_recover().remove(&self.key);
    }
}

/// Marks `key` busy, or `None` when it already is.
pub fn mark<'a>(set: &'a Mutex<HashSet<String>>, key: &str) -> Option<Marked<'a>> {
    let mut busy = set.lock_or_recover();
    busy.insert(key.to_string()).then(|| Marked {
        set,
        key: key.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn a_poisoned_lock_is_still_usable() {
        let lock = Arc::new(Mutex::new(1));
        let poisoner = lock.clone();
        let _ = std::thread::spawn(move || {
            let _guard = poisoner.lock().unwrap();
            panic!("poison the lock");
        })
        .join();
        assert!(lock.lock().is_err(), "the lock must be poisoned");
        *lock.lock_or_recover() += 1;
        assert_eq!(*lock.lock_or_recover(), 2);
    }
}
