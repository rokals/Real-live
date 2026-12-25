use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};

/// Cadence exacte en fraction : 59,94 i/s vaut 60000/1001, jamais un arrondi.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FrameRate {
    pub num: u32,
    pub den: u32,
}

impl FrameRate {
    pub const fn new(num: u32, den: u32) -> Self {
        Self { num, den }
    }

    pub fn fps(self) -> f64 {
        self.num as f64 / self.den as f64
    }

    /// Instant de l'image `n` depuis le départ. Calculé depuis zéro à chaque
    /// fois : aucune erreur ne s'accumule, même après des jours d'antenne.
    pub fn time_of(self, n: u64) -> Duration {
        let ns = n as u128 * self.den as u128 * 1_000_000_000 / self.num as u128;
        Duration::new((ns / 1_000_000_000) as u64, (ns % 1_000_000_000) as u32)
    }

    pub fn frame_duration(self) -> Duration {
        self.time_of(1)
    }

    /// Numéro de la dernière image due à `elapsed`.
    pub fn index_at(self, elapsed: Duration) -> u64 {
        // +1 ns : `time_of` arrondit vers le bas, on veut l'aller-retour exact.
        ((elapsed.as_nanos() + 1) * self.num as u128 / (self.den as u128 * 1_000_000_000)) as u64
    }
}

/// Format de la sortie programme.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VideoFormat {
    pub width: u32,
    pub height: u32,
    pub rate: FrameRate,
}

impl VideoFormat {
    pub const fn new(width: u32, height: u32, num: u32, den: u32) -> Self {
        Self { width, height, rate: FrameRate::new(num, den) }
    }

    pub const PRESETS: [VideoFormat; 9] = [
        Self::new(1280, 720, 50, 1),
        Self::new(1280, 720, 60, 1),
        Self::new(1920, 1080, 25, 1),
        Self::new(1920, 1080, 30, 1),
        Self::new(1920, 1080, 50, 1),
        Self::new(1920, 1080, 60000, 1001),
        Self::new(1920, 1080, 60, 1),
        Self::new(3840, 2160, 25, 1),
        Self::new(3840, 2160, 50, 1),
    ];

    pub fn aspect(self) -> f32 {
        self.width as f32 / self.height as f32
    }

    /// Nom court : `1080p50`, `1080p59.94`.
    pub fn label(self) -> String {
        if self.rate.den == 1 {
            format!("{}p{}", self.height, self.rate.num)
        } else {
            format!("{}p{:.2}", self.height, self.rate.fps())
        }
    }
}

impl Default for VideoFormat {
    fn default() -> Self {
        Self::new(1920, 1080, 50, 1)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Tick {
    pub index: u64,
    /// Images sautées juste avant celle-ci, faute de temps.
    pub skipped: u64,
    /// Retard au réveil par rapport à l'instant idéal.
    pub late: Duration,
}

/// Métronome du moteur.
pub struct Ticker {
    rate: FrameRate,
    start: Instant,
    next: u64,
}

/// Marge finale attendue activement : le réveil du système n'est pas assez fin.
const SPIN: Duration = Duration::from_micros(500);

impl Ticker {
    pub fn new(rate: FrameRate) -> Self {
        Self { rate, start: Instant::now(), next: 0 }
    }

    pub fn rate(&self) -> FrameRate {
        self.rate
    }

    /// Attend l'image suivante. En cas de gros retard, saute les images
    /// manquées au lieu de les rejouer en rafale.
    pub fn wait(&mut self) -> Tick {
        let due = self.rate.time_of(self.next);
        loop {
            let left = due.saturating_sub(self.start.elapsed());
            if left.is_zero() {
                break;
            }
            if left > SPIN {
                std::thread::sleep(left - SPIN);
            } else {
                std::thread::yield_now();
            }
        }
        let now = self.start.elapsed();
        let current = self.rate.index_at(now).max(self.next);
        let skipped = current - self.next;
        self.next = current + 1;
        Tick { index: current, skipped, late: now.saturating_sub(self.rate.time_of(current)) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_drift_at_5994() {
        let r = FrameRate::new(60000, 1001);
        // 60000 images font exactement 1001 s, même au bout de 1000 tours.
        assert_eq!(r.time_of(60_000_000), Duration::from_secs(1_001_000));
    }

    #[test]
    fn index_and_time_are_inverse() {
        for f in VideoFormat::PRESETS {
            for n in (0..5_000).chain(9_999_000..10_000_000) {
                assert_eq!(f.rate.index_at(f.rate.time_of(n)), n, "{}", f.label());
            }
        }
    }

    #[test]
    fn late_ticker_skips_instead_of_bursting() {
        let mut t = Ticker::new(FrameRate::new(100, 1));
        assert_eq!(t.wait().skipped, 0);
        std::thread::sleep(Duration::from_millis(55));
        let tick = t.wait();
        assert!(tick.skipped >= 4, "{tick:?}");
        let n = t.wait();
        assert_eq!(n.index, tick.index + 1 + n.skipped);
    }

    #[test]
    fn labels() {
        assert_eq!(VideoFormat::default().label(), "1080p50");
        assert_eq!(VideoFormat::PRESETS[5].label(), "1080p59.94");
    }
}
