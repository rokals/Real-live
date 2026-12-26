//! Niveau perçu en LUFS, d'après la norme ITU-R BS.1770 (EBU R128).
use crate::{Frame, RATE};
use std::collections::VecDeque;

/// Tranche de base de la norme : 100 ms.
const STEP: usize = RATE as usize / 10;
/// Fenêtre « court terme » : 3 secondes.
const SHORT: usize = 30;
/// En dessous, c'est du silence : la norme l'ignore.
const SILENT: f32 = -70.0;

/// Les deux filtres de la norme, donnés pour 48 kHz : effet de la tête, puis grave.
const FILTERS: [([f64; 3], [f64; 2]); 2] = [
    ([1.53512485958697, -2.69169618940638, 1.19839281085285], [-1.69065929318241, 0.73248077421585]),
    ([1.0, -2.0, 1.0], [-1.99004745483398, 0.99007225036621]),
];

fn lufs(power: f64) -> f32 {
    if power <= 0.0 { -200.0 } else { (-0.691 + 10.0 * power.log10()) as f32 }
}

#[derive(Default)]
pub struct Loudness {
    state: [[[f64; 2]; 2]; 2],
    sum: f64,
    count: usize,
    /// Énergie des dernières tranches.
    recent: VecDeque<f64>,
    /// Répartition des blocs de 400 ms par dixième de LUFS, au-dessus du silence :
    /// (nombre, énergie). La place reste fixe, même pour un fichier de dix heures.
    histogram: Vec<(u64, f64)>,
    pub peak: f32,
}

impl Loudness {
    pub fn feed(&mut self, block: &[Frame]) {
        for f in block {
            for (c, v) in f.iter().enumerate() {
                self.peak = self.peak.max(v.abs());
                let mut x = *v as f64;
                for (z, (b, a)) in self.state.iter_mut().map(|s| &mut s[c]).zip(FILTERS) {
                    let y = b[0] * x + z[0];
                    z[0] = b[1] * x - a[0] * y + z[1];
                    z[1] = b[2] * x - a[1] * y;
                    x = y;
                }
                self.sum += x * x;
            }
            self.count += 1;
            if self.count == STEP {
                self.step();
            }
        }
    }

    fn step(&mut self) {
        self.recent.push_back(self.sum / STEP as f64);
        (self.sum, self.count) = (0.0, 0);
        if self.recent.len() > SHORT {
            self.recent.pop_front();
        }
        for z in self.state.iter_mut().flatten().flatten() {
            // Les nombres minuscules ralentissent le processeur.
            if z.abs() < 1e-20 {
                *z = 0.0;
            }
        }
        // Blocs de 400 ms qui se chevauchent aux trois quarts.
        let Some(power) = self.over(4) else { return };
        let level = lufs(power);
        if level >= SILENT {
            self.histogram.resize(1000, (0, 0.0));
            let slot = &mut self.histogram[(((level - SILENT) * 10.0) as usize).min(999)];
            *slot = (slot.0 + 1, slot.1 + power);
        }
    }

    fn over(&self, steps: usize) -> Option<f64> {
        (self.recent.len() >= steps).then(|| self.recent.iter().rev().take(steps).sum::<f64>() / steps as f64)
    }

    /// Niveau des trois dernières secondes ; rien dans le silence.
    pub fn short_term(&self) -> Option<f32> {
        self.over(self.recent.len().clamp(4, SHORT)).map(lufs).filter(|l| *l >= SILENT)
    }

    /// Niveau de l'ensemble, passages calmes écartés ; rien si tout est silencieux.
    pub fn integrated(&self) -> Option<f32> {
        let mean = |from: usize| {
            let (n, sum) =
                self.histogram.iter().skip(from).fold((0, 0.0), |(n, s), slot| (n + slot.0, s + slot.1));
            (n > 0).then(|| sum / n as f64)
        };
        let gate = lufs(mean(0)?) - 10.0;
        mean(((gate - SILENT) * 10.0).max(0.0) as usize).map(lufs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(hz: f64, db: f64, seconds: f64) -> Vec<Frame> {
        let level = 10f64.powf(db / 20.0);
        let at = |n: usize| (std::f64::consts::TAU * hz * n as f64 / RATE as f64).sin() * level;
        (0..(seconds * RATE as f64) as usize).map(|n| [at(n) as f32; 2]).collect()
    }

    fn measure(parts: &[(f64, f64)]) -> f32 {
        let mut l = Loudness::default();
        parts.iter().for_each(|(db, seconds)| l.feed(&tone(1000.0, *db, *seconds)));
        l.integrated().unwrap()
    }

    /// Cas officiels d'essai du document EBU Tech 3341, à 0,1 LU près.
    #[test]
    fn matches_the_official_test_cases() {
        for (parts, wanted) in [
            (vec![(-23.0, 20.0)], -23.0),
            (vec![(-33.0, 20.0)], -33.0),
            (vec![(-36.0, 10.0), (-23.0, 60.0), (-36.0, 10.0)], -23.0),
            (vec![(-72.0, 10.0), (-36.0, 10.0), (-23.0, 60.0), (-36.0, 10.0), (-72.0, 10.0)], -23.0),
        ] {
            let got = measure(&parts);
            assert!((got - wanted).abs() <= 0.1, "{got} au lieu de {wanted}");
        }
    }

    #[test]
    fn silence_has_no_level() {
        let mut l = Loudness::default();
        l.feed(&vec![[0.0; 2]; 96_000]);
        assert!(l.integrated().is_none() && l.short_term().is_none());
        l.feed(&tone(1000.0, -20.0, 3.0));
        assert!((l.short_term().unwrap() + 20.0).abs() < 0.1);
    }
}
