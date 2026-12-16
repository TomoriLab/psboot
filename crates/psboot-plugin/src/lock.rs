//! What a plugin keeps between hooks.
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, Ordering};

/// What a plugin keeps between hooks: one caller at a time has it. Not for the time of a call that comes back to it.
pub struct Lock<T> {
    held: AtomicBool,
    value: UnsafeCell<T>,
}

// SAFETY: `with` gives the value to one caller at a time.
unsafe impl<T: Send> Sync for Lock<T> {}

impl<T> Lock<T> {
    pub const fn new(value: T) -> Self {
        Lock { held: AtomicBool::new(false), value: UnsafeCell::new(value) }
    }

    pub fn with<R>(&self, f: impl FnOnce(&mut T) -> R) -> R {
        while self.held.swap(true, Ordering::Acquire) {
            core::hint::spin_loop();
        }
        let r = f(unsafe { &mut *self.value.get() });
        self.held.store(false, Ordering::Release);
        r
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;

    #[test]
    fn lock() {
        extern crate std;
        static N: Lock<u32> = Lock::new(0);
        let threads: Vec<_> =
            (0..4).map(|_| std::thread::spawn(|| (0..10_000).for_each(|_| N.with(|n| *n += 1)))).collect();
        threads.into_iter().for_each(|t| t.join().unwrap());
        assert_eq!(N.with(|n| *n), 40_000);
    }
}
