use crate::{Frame, RATE, SILENCE};

/// Niveau d'un son, en facteur (1 = 0 dBFS).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Level {
    /// Crête, qui redescend doucement comme sur une console.
    pub peak: [f32; 2],
    pub rms: [f32; 2],
    /// A saturé dans les deux dernières secondes.
    pub clipped: bool,
}

#[derive(Clone, Copy, Default)]
pub struct Meter {
    level: Level,
    clip: f32,
}

impl Meter {
    pub fn feed(&mut self, block: &[Frame]) {
        if block.is_empty() {
            return;
        }
        let seconds = block.len() as f32 / RATE as f32;
        // 20 dB en 1,7 s, la retombée habituelle d'un crête-mètre.
        let fall = 10f32.powf(-20.0 / 1.7 * seconds / 20.0);
        let smooth = (seconds / 0.3).min(1.0);
        self.clip = (self.clip - seconds).max(0.0);
        for c in 0..2 {
            let (mut peak, mut sum) = (0f32, 0f32);
            for f in block {
                peak = peak.max(f[c].abs());
                sum += f[c] * f[c];
            }
            if peak >= 1.0 {
                self.clip = 2.0;
            }
            self.level.peak[c] = peak.max(self.level.peak[c] * fall);
            let power = self.level.rms[c] * self.level.rms[c];
            self.level.rms[c] = (power + (sum / block.len() as f32 - power) * smooth).max(0.0).sqrt();
        }
        self.level.clipped = self.clip > 0.0;
    }

    pub fn level(&self) -> Level {
        self.level
    }
}

/// Efface les claquements : quand le son saute, l'écart est rattrapé en
/// quelques millisecondes au lieu d'être franchi d'un coup.
#[derive(Clone, Copy, Default)]
pub struct Declick {
    last: Frame,
    offset: Frame,
}

impl Declick {
    /// `jump` : ce bloc ne suit pas le précédent.
    pub fn run(&mut self, block: &mut [Frame], jump: bool) {
        if jump && let Some(first) = block.first() {
            self.offset = [self.last[0] - first[0], self.last[1] - first[1]];
        }
        for f in block.iter_mut() {
            for c in 0..2 {
                f[c] += self.offset[c];
                self.offset[c] *= 0.985;
            }
        }
        if self.offset.iter().all(|o| o.abs() < 1e-6) {
            self.offset = SILENCE;
        }
        if let Some(f) = block.last() {
            self.last = *f;
        }
    }

    /// Plus rien à rendre : on peut s'arrêter sans claquer.
    pub fn quiet(&self) -> bool {
        self.last.iter().chain(&self.offset).all(|v| v.abs() < 1e-5)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn meter_reads_the_right_level_and_falls_back() {
        let mut m = Meter::default();
        let loud: Vec<Frame> = (0..960).map(|i| [(i as f32 * 0.2).sin() * 0.5, 0.0]).collect();
        for _ in 0..100 {
            m.feed(&loud);
        }
        let l = m.level();
        assert!((l.peak[0] - 0.5).abs() < 0.01 && l.peak[1] == 0.0 && !l.clipped);
        assert!((l.rms[0] - 0.5 / 2f32.sqrt()).abs() < 0.01);
        for _ in 0..85 {
            m.feed(&[SILENCE; 960]);
        }
        // 1,7 s plus tard : 20 dB de moins.
        assert!((m.level().peak[0] - 0.05).abs() < 0.005);
        m.feed(&[[1.2, 0.0]; 960]);
        assert!(m.level().clipped);
    }

    #[test]
    fn jumps_do_not_click() {
        let mut d = Declick::default();
        let mut a = [[0.8, -0.8]; 960];
        d.run(&mut a, true);
        assert!(a[0][0].abs() < 1e-6 && (a[959][0] - 0.8).abs() < 1e-3);
        let mut b = [SILENCE; 960];
        d.run(&mut b, true);
        assert!((b[0][0] - 0.8).abs() < 1e-3 && b[959][0].abs() < 1e-3);
        let worst = b.windows(2).map(|w| (w[0][0] - w[1][0]).abs()).fold(0.0, f32::max);
        assert!(worst < 0.02, "{worst}");
    }
}
