//! Sonnette : réveille un fil qui surveille plusieurs choses à la fois.
use rl_core::Hold;
use std::sync::{Condvar, Mutex};
use std::time::Duration;

#[derive(Default)]
pub(crate) struct Bell {
    rings: Mutex<u64>,
    rung: Condvar,
}

impl Bell {
    pub fn ring(&self) {
        *self.rings.hold() += 1;
        self.rung.notify_all();
    }

    /// À lire avant de regarder ce qui a changé, pour ne rien manquer.
    pub fn count(&self) -> u64 {
        *self.rings.hold()
    }

    /// Attend un coup donné depuis `seen`, ou la fin du délai.
    pub fn wait(&self, seen: u64, limit: Option<Duration>) {
        let rings = self.rings.hold();
        match limit {
            Some(d) => drop(self.rung.wait_timeout_while(rings, d, |r| *r == seen).unwrap()),
            None => drop(self.rung.wait_while(rings, |r| *r == seen).unwrap()),
        }
    }
}
