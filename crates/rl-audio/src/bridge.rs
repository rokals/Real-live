use crate::{Frame, RATE, SILENCE};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

/// Demi-largeur du filtre, en échantillons.
const HALF: usize = 16;
const TAPS: usize = HALF * 2;
const PHASES: usize = 256;
/// Écart de vitesse maximal pour suivre l'autre horloge : 0,5 %, inaudible.
const MAX_ADJUST: f64 = 0.005;
/// Retard toléré au-delà de la cible avant de sauter en avant, en secondes.
const EXCESS: f64 = 0.25;
const FADE: f32 = 1.0 / 240.0;

/// File d'attente entre deux horloges : la carte son et l'ordinateur ne comptent
/// jamais exactement 48 000 échantillons par seconde de la même façon. La vitesse
/// de lecture est corrigée en continu pour garder toujours la même avance.
#[derive(Clone)]
pub struct Bridge(Arc<Mutex<State>>);

struct State {
    queue: VecDeque<Frame>,
    rate_in: f64,
    rate_out: f64,
    /// Avance voulue, en secondes, en plus de la taille des blocs échangés.
    target: f64,
    /// Plus gros blocs vus, en secondes.
    pushed: f64,
    pulled: f64,
    /// Position de lecture après `HALF - 1` échantillons gardés pour le filtre.
    phase: f64,
    average: f64,
    flowing: bool,
    last: Frame,
    fade: f32,
    kernel: Vec<[f32; TAPS]>,
    cuts: u64,
}

/// Filtre passe-bas échantillonné finement, coupé à la plus basse des deux cadences.
fn kernel(cutoff: f64) -> Vec<[f32; TAPS]> {
    let one = |phase: usize| {
        let shift = phase as f64 / PHASES as f64;
        let mut taps = [0.0; TAPS];
        for (n, t) in taps.iter_mut().enumerate() {
            let x = n as f64 - (HALF - 1) as f64 - shift;
            let a = std::f64::consts::PI * x * cutoff;
            let sinc = if a.abs() < 1e-9 { 1.0 } else { a.sin() / a };
            // Fenêtre de Blackman-Harris : les images du signal tombent sous −90 dB.
            let w = std::f64::consts::PI * (x / HALF as f64 + 1.0);
            let window = 0.35875 - 0.48829 * w.cos() + 0.14128 * (2.0 * w).cos() - 0.01168 * (3.0 * w).cos();
            *t = sinc * cutoff * if x.abs() < HALF as f64 { window } else { 0.0 };
        }
        let sum: f64 = taps.iter().sum();
        taps.map(|t| (t / sum) as f32)
    };
    (0..=PHASES).map(one).collect()
}

impl Bridge {
    /// `target` : avance à garder, en secondes.
    pub fn new(target: f64) -> Self {
        let rate = RATE as f64;
        Self(Arc::new(Mutex::new(State {
            queue: VecDeque::new(),
            rate_in: rate,
            rate_out: rate,
            target,
            pushed: 0.0,
            pulled: 0.0,
            phase: 0.0,
            average: 0.0,
            flowing: false,
            last: SILENCE,
            fade: 0.0,
            kernel: kernel(0.95),
            cuts: 0,
        })))
    }

    /// Cadences annoncées de chaque côté ; vide la file.
    pub fn set_rates(&self, input: u32, output: u32) {
        let mut s = self.0.lock().unwrap();
        (s.rate_in, s.rate_out) = (input.max(1) as f64, output.max(1) as f64);
        s.kernel = kernel(0.95 * (s.rate_out / s.rate_in).min(1.0));
        s.queue.clear();
        (s.flowing, s.phase, s.pushed, s.pulled) = (false, 0.0, 0.0, 0.0);
    }

    pub fn push(&self, frames: &[Frame]) {
        let mut s = self.0.lock().unwrap();
        s.pushed = s.pushed.max(frames.len() as f64 / s.rate_in).min(0.5);
        s.queue.extend(frames);
        // Personne ne lit : on n'empile pas des minutes de son.
        let most = ((s.goal() + EXCESS * 2.0) * s.rate_in) as usize + TAPS;
        if s.queue.len() > most {
            let extra = s.queue.len() - most;
            s.queue.drain(..extra);
        }
    }

    /// Remplit `out`, de silence s'il n'y a pas encore assez d'avance.
    pub fn pull(&self, out: &mut [Frame]) {
        self.0.lock().unwrap().pull(out);
    }

    /// Coupures depuis l'ouverture, faute de son arrivé à temps.
    pub fn cuts(&self) -> u64 {
        self.0.lock().unwrap().cuts
    }

    /// Avance actuelle, en secondes.
    pub fn delay(&self) -> f64 {
        let s = self.0.lock().unwrap();
        s.level() / s.rate_in
    }

    /// Vrai si du son passe en ce moment.
    pub fn flowing(&self) -> bool {
        self.0.lock().unwrap().flowing
    }
}

impl State {
    fn goal(&self) -> f64 {
        self.target + self.pushed.max(self.pulled)
    }

    /// Échantillons d'avance sur la lecture.
    fn level(&self) -> f64 {
        (self.queue.len() as f64 - TAPS as f64 - self.phase).max(0.0)
    }

    fn pull(&mut self, out: &mut [Frame]) {
        let block = out.len() as f64 / self.rate_out;
        self.pulled = self.pulled.max(block).min(0.5);
        let goal = self.goal() * self.rate_in;
        if !self.flowing && self.level() >= goal {
            self.flowing = true;
            self.fade = 0.0;
            self.average = self.level();
        }
        if self.flowing {
            if self.level() > goal + EXCESS * self.rate_in {
                let extra = (self.level() - goal) as usize;
                self.queue.drain(..extra);
                self.average = self.level();
                self.fade = 0.0;
            }
            self.average += (self.level() - self.average) * block.min(1.0);
        }
        // La file se mesure juste avant un prélèvement : pleine en moyenne.
        let error = (self.average - goal) / goal.max(1.0);
        let adjust = (error * 0.002).clamp(-MAX_ADJUST, MAX_ADJUST);
        let step = self.rate_in / self.rate_out * (1.0 + adjust);
        for o in out {
            if self.flowing && self.queue.len() < TAPS + 1 {
                self.flowing = false;
                self.cuts += 1;
            }
            if !self.flowing {
                // Pas de coupure nette, qui claquerait.
                self.last = self.last.map(|v| v * 0.98);
                *o = self.last;
                continue;
            }
            let at = self.phase * PHASES as f64;
            let (n, between) = (at as usize, at.fract() as f32);
            let (a, b) = (&self.kernel[n], &self.kernel[n + 1]);
            let mut sum = SILENCE;
            for (i, f) in self.queue.range(..TAPS).enumerate() {
                let k = a[i] + (b[i] - a[i]) * between;
                sum[0] += f[0] * k;
                sum[1] += f[1] * k;
            }
            self.fade = (self.fade + FADE).min(1.0);
            self.last = sum.map(|v| v * self.fade);
            *o = self.last;
            self.phase += step;
            while self.phase >= 1.0 {
                self.phase -= 1.0;
                self.queue.pop_front();
                if self.queue.len() < TAPS {
                    break;
                }
            }
            self.phase = self.phase.min(0.999_999);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(hz: f64, rate: f64, from: usize, n: usize) -> Vec<Frame> {
        let at = |i: usize| ((from + i) as f64 * hz * std::f64::consts::TAU / rate).sin() as f32 * 0.5;
        (0..n).map(|i| [at(i), at(i)]).collect()
    }

    /// Énergie de tout ce qui n'est pas la note, en dB par rapport à elle : on
    /// retire la meilleure sinusoïde au sens des moindres carrés.
    fn noise(signal: &[Frame], hz: f64) -> f64 {
        let w = hz * std::f64::consts::TAU / RATE as f64;
        let (mut cc, mut ss, mut cs, mut xc, mut xs) = (0.0, 0.0, 0.0, 0.0, 0.0);
        for (i, f) in signal.iter().enumerate() {
            let ((s, c), x) = ((w * i as f64).sin_cos(), f[0] as f64);
            (cc, ss, cs) = (cc + c * c, ss + s * s, cs + c * s);
            (xc, xs) = (xc + x * c, xs + x * s);
        }
        let d = cc * ss - cs * cs;
        let (a, b) = ((xc * ss - xs * cs) / d, (xs * cc - xc * cs) / d);
        let (mut rest, mut total) = (0.0, 0.0);
        for (i, f) in signal.iter().enumerate() {
            let (s, c) = (w * i as f64).sin_cos();
            rest += (f[0] as f64 - a * c - b * s).powi(2);
            total += (f[0] as f64).powi(2);
        }
        10.0 * (rest / total).log10()
    }

    /// La correction d'horloge décale la note de moins d'un centième de demi-ton :
    /// ce n'est pas du bruit, on cherche donc la fréquence juste autour.
    fn pure(signal: &[Frame], hz: f64) -> f64 {
        let mut best = (f64::MAX, 0.0);
        for step in [2e-5, 2e-6, 2e-7] {
            let center = best.1;
            for n in -30..=30 {
                let shift = center + n as f64 * step;
                let level = noise(signal, hz * (1.0 + shift));
                if level < best.0 {
                    best = (level, shift);
                }
            }
        }
        best.0
    }

    /// 44,1 kHz d'un côté, 48 de l'autre : la note reste pure.
    #[test]
    fn converts_rates_cleanly() {
        for (rate, hz, limit) in [(44_100, 997.0, -75.0), (96_000, 997.0, -75.0), (44_100, 12_000.0, -75.0)] {
            let b = Bridge::new(0.03);
            b.set_rates(rate, RATE);
            let mut out = Vec::new();
            for n in 0..100 {
                let chunk = rate as usize / 50;
                b.push(&sine(hz, rate as f64, n * chunk, chunk));
                let mut block = [SILENCE; 960];
                b.pull(&mut block);
                out.extend(block);
            }
            assert_eq!(b.cuts(), 0);
            let n = out[48_000..].chunks(480).map(|c| pure(c, hz)).fold(f64::MIN, f64::max);
            assert!(n < limit, "{rate} Hz, note {hz} : bruit {n:.1} dB");
        }
    }

    /// Une carte 300 ppm trop rapide ou trop lente : trois minutes sans coupure
    /// ni retard qui s'accumule.
    #[test]
    fn follows_a_drifting_clock() {
        for drift in [-3e-4, 3e-4] {
            let b = Bridge::new(0.03);
            let mut due = 0.0;
            let mut block = vec![SILENCE; 480];
            for _ in 0..9_000 {
                b.push(&[[0.1; 2]; 960]);
                due += 960.0 * (1.0 + drift);
                while due >= 480.0 {
                    b.pull(&mut block);
                    due -= 480.0;
                }
            }
            assert_eq!(b.cuts(), 0, "dérive {drift}");
            assert!(b.delay() < 0.09, "dérive {drift} : {:.3} s", b.delay());
        }
    }

    #[test]
    fn a_gap_is_silent_then_recovers() {
        let b = Bridge::new(0.02);
        let mut block = [SILENCE; 960];
        for _ in 0..10 {
            b.push(&[[0.5; 2]; 960]);
            b.pull(&mut block);
        }
        assert!((block[500][0] - 0.5).abs() < 0.01);
        for _ in 0..10 {
            b.pull(&mut block);
        }
        assert!(block[959][0].abs() < 1e-3 && !b.flowing());
        // Un gros paquet en retard ne laisse pas de décalage derrière lui.
        b.push(&vec![[0.5; 2]; 48_000]);
        for _ in 0..5 {
            b.push(&[[0.5; 2]; 960]);
            b.pull(&mut block);
        }
        assert!((block[959][0] - 0.5).abs() < 0.01 && b.delay() < 0.6, "{}", b.delay());
    }
}
