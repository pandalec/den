use std::collections::HashSet;
use std::sync::{Mutex, MutexGuard, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};

/// Poison is ignored on purpose: a panicked task must not take down every
/// later request; the guarded data (caches, maps, counters) stays usable.
pub trait LockExt<T> {
    fn lock_or_recover(&self) -> MutexGuard<'_, T>;
}

impl<T> LockExt<T> for Mutex<T> {
    fn lock_or_recover(&self) -> MutexGuard<'_, T> {
        self.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

pub trait RwLockExt<T> {
    fn read_or_recover(&self) -> RwLockReadGuard<'_, T>;
    fn write_or_recover(&self) -> RwLockWriteGuard<'_, T>;
}

impl<T> RwLockExt<T> for RwLock<T> {
    fn read_or_recover(&self) -> RwLockReadGuard<'_, T> {
        self.read().unwrap_or_else(PoisonError::into_inner)
    }

    fn write_or_recover(&self) -> RwLockWriteGuard<'_, T> {
        self.write().unwrap_or_else(PoisonError::into_inner)
    }
}

pub struct Marked<'a> {
    set: &'a Mutex<HashSet<String>>,
    key: String,
}

impl Drop for Marked<'_> {
    fn drop(&mut self) {
        self.set.lock_or_recover().remove(&self.key);
    }
}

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

    #[test]
    fn a_poisoned_rwlock_is_still_usable() {
        let lock = Arc::new(RwLock::new(1));
        let poisoner = lock.clone();
        let _ = std::thread::spawn(move || {
            let _guard = poisoner.write().unwrap();
            panic!("poison the lock");
        })
        .join();
        assert!(lock.read().is_err(), "the lock must be poisoned");
        assert!(lock.write().is_err(), "the lock must be poisoned");
        *lock.write_or_recover() += 1;
        assert_eq!(*lock.read_or_recover(), 2);
    }
}
