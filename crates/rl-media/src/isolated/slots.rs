//! Emplacements d'images partagés avec un processus de lecture, réemployés
//! d'une image à l'autre.
use super::shm::Segment;
use super::wire::Place;
use rl_core::Hold;
use std::collections::HashMap;
use std::io;
use std::sync::{Arc, Mutex};

/// Emplacements vides gardés sous la main ; le reste est rendu au système.
const SPARE: usize = 2;

struct Entry {
    segment: Segment,
    place: Place,
}

#[derive(Default)]
struct Inner {
    free: Vec<Entry>,
    /// Confiés au processus, par numéro.
    lent: HashMap<u32, Entry>,
    next: u32,
}

#[derive(Clone, Default)]
pub(crate) struct Slots(Arc<Mutex<Inner>>);

/// Image posée dans un emplacement ; il est réemployé une fois l'image lâchée.
pub(crate) struct Slot {
    entry: Option<Entry>,
    home: Slots,
}

impl Slots {
    /// Confie un emplacement au processus.
    pub fn lend(&self, bytes: usize) -> io::Result<Place> {
        let mut s = self.0.hold();
        let entry = match s.free.iter().position(|e| e.place.bytes == bytes) {
            Some(n) => s.free.swap_remove(n),
            None => {
                let (segment, name) = Segment::create(bytes)?;
                s.next += 1;
                Entry { segment, place: Place { id: s.next, name, bytes } }
            }
        };
        let place = entry.place.clone();
        s.lent.insert(place.id, entry);
        Ok(place)
    }

    /// Reprend un emplacement rempli.
    pub fn take(&self, id: u32) -> Option<Slot> {
        let entry = self.0.hold().lent.remove(&id)?;
        Some(Slot { entry: Some(entry), home: self.clone() })
    }

    /// Rend au système ce qui ne sert plus. Numéros que le processus peut oublier.
    pub fn trim(&self) -> Vec<u32> {
        let mut s = self.0.hold();
        let extra = s.free.len().saturating_sub(SPARE);
        let old: Vec<_> = s.free.drain(..extra).collect();
        drop(s);
        old.iter().map(|e| e.place.id).collect()
    }
}

impl Slot {
    pub fn read(&self) -> &[u8] {
        self.entry.as_ref().map_or(&[], |e| e.segment.read())
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        if let Some(e) = self.entry.take() {
            // Sans jamais bloquer longtemps : le moteur lâche ses images ici.
            self.home.0.hold().free.push(e);
        }
    }
}
