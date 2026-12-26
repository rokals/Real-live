use std::sync::{Mutex, MutexGuard, PoisonError};

/// Verrou pris même si un autre fil est tombé en le tenant : une erreur dans un
/// coin du logiciel ne doit pas se propager à tout le reste.
pub trait Hold<T: ?Sized> {
    fn hold(&self) -> MutexGuard<'_, T>;
}

impl<T: ?Sized> Hold<T> for Mutex<T> {
    fn hold(&self) -> MutexGuard<'_, T> {
        self.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[test]
fn a_fallen_thread_does_not_lock_the_others_out() {
    let m = Mutex::new(1);
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _held = m.hold();
        panic!("exprès");
    }));
    assert!(m.is_poisoned());
    assert_eq!(*m.hold(), 1);
}
