use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering::*};

/// Plafond de mémoire partagé par toutes les files d'images décodées.
///
/// Chaque image en attente détient un [`Permit`] ; le rendre (en le lâchant)
/// libère sa part. `reserve_forced` existe pour le minimum vital de chaque
/// source : sans lui, une source gourmande pourrait affamer les autres.
#[derive(Clone, Debug)]
pub struct MemoryBudget(Arc<Inner>);

#[derive(Debug)]
struct Inner {
    limit: AtomicUsize,
    used: AtomicUsize,
    peak: AtomicUsize,
}

impl MemoryBudget {
    pub fn new(limit: usize) -> Self {
        Self(Arc::new(Inner {
            limit: AtomicUsize::new(limit),
            used: AtomicUsize::new(0),
            peak: AtomicUsize::new(0),
        }))
    }

    pub fn try_reserve(&self, bytes: usize) -> Option<Permit> {
        let limit = self.limit();
        self.0
            .used
            .try_update(AcqRel, Acquire, |u| u.checked_add(bytes).filter(|n| *n <= limit))
            .ok()
            .map(|old| self.permit(old, bytes))
    }

    pub fn reserve_forced(&self, bytes: usize) -> Permit {
        let old = self.0.used.fetch_add(bytes, AcqRel);
        self.permit(old, bytes)
    }

    fn permit(&self, old: usize, bytes: usize) -> Permit {
        self.0.peak.fetch_max(old + bytes, AcqRel);
        Permit { inner: self.0.clone(), bytes }
    }

    pub fn used(&self) -> usize {
        self.0.used.load(Acquire)
    }

    pub fn peak(&self) -> usize {
        self.0.peak.load(Acquire)
    }

    pub fn limit(&self) -> usize {
        self.0.limit.load(Acquire)
    }

    pub fn set_limit(&self, bytes: usize) {
        self.0.limit.store(bytes, Release);
    }
}

#[derive(Debug)]
pub struct Permit {
    inner: Arc<Inner>,
    bytes: usize,
}

impl Drop for Permit {
    fn drop(&mut self) {
        self.inner.used.fetch_sub(self.bytes, AcqRel);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn respects_limit_and_releases() {
        let b = MemoryBudget::new(100);
        let a = b.try_reserve(60).unwrap();
        assert!(b.try_reserve(41).is_none());
        let forced = b.reserve_forced(50);
        assert_eq!(b.used(), 110);
        drop((a, forced));
        assert_eq!((b.used(), b.peak()), (0, 110));
    }

    #[test]
    fn never_exceeds_limit_across_threads() {
        let b = MemoryBudget::new(1000);
        std::thread::scope(|s| {
            for _ in 0..4 {
                s.spawn(|| {
                    for _ in 0..20_000 {
                        let _p = b.try_reserve(300);
                    }
                });
            }
        });
        assert_eq!(b.used(), 0);
        assert!(b.peak() <= 1000);
    }
}
