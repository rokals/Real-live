//! Traitements d'une tranche, dans l'ordre d'une console : retard, coupe-bas,
//! porte, égaliseur, compresseur, puis limiteur après le fader.
use crate::{Declick, Frame, RATE, SILENCE, decibels};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::f64::consts::TAU;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Band {
    pub hz: f32,
    pub db: f32,
    /// Finesse ; sans effet sur les deux bandes du bord.
    pub q: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Gate {
    pub on: bool,
    pub threshold_db: f32,
    pub release_ms: f32,
}

impl Default for Gate {
    fn default() -> Self {
        Self { on: false, threshold_db: -45.0, release_ms: 200.0 }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Compressor {
    pub on: bool,
    pub threshold_db: f32,
    pub ratio: f32,
    pub attack_ms: f32,
    pub release_ms: f32,
    /// Remonte ce qui a été baissé.
    pub makeup_db: f32,
}

impl Default for Compressor {
    fn default() -> Self {
        Self {
            on: false,
            threshold_db: -20.0,
            ratio: 3.0,
            attack_ms: 10.0,
            release_ms: 150.0,
            makeup_db: 0.0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Limiter {
    pub on: bool,
    pub ceiling_db: f32,
}

impl Default for Limiter {
    fn default() -> Self {
        Self { on: false, ceiling_db: -1.0 }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Effects {
    /// Pour recaler un son en avance sur son image.
    pub delay_ms: f32,
    pub low_cut: bool,
    pub low_cut_hz: f32,
    pub gate: Gate,
    pub eq: bool,
    /// Du grave à l'aigu : la première et la dernière agissent sur tout le bord.
    pub bands: [Band; 4],
    pub compressor: Compressor,
    pub limiter: Limiter,
}

impl Default for Effects {
    fn default() -> Self {
        let band = |hz, q| Band { hz, db: 0.0, q };
        Self {
            delay_ms: 0.0,
            low_cut: false,
            low_cut_hz: 80.0,
            gate: Gate::default(),
            eq: false,
            bands: [band(120.0, 0.7), band(500.0, 1.0), band(3000.0, 1.0), band(8000.0, 0.7)],
            compressor: Compressor::default(),
            limiter: Limiter::default(),
        }
    }
}

/// Retard le plus long.
pub const MAX_DELAY_MS: f32 = 2000.0;

impl Effects {
    /// Bon point de départ pour une voix.
    pub fn voice(self) -> Self {
        let band = |hz, db, q| Band { hz, db, q };
        Self {
            low_cut: true,
            low_cut_hz: 90.0,
            eq: true,
            bands: [
                band(150.0, -1.5, 0.7),
                band(350.0, -2.5, 1.0),
                band(3500.0, 2.5, 0.8),
                band(10_000.0, 1.5, 0.7),
            ],
            compressor: Compressor { on: true, makeup_db: 4.0, ..Default::default() },
            limiter: Limiter { on: true, ..self.limiter },
            ..self
        }
    }

    /// Au moins un traitement est en marche.
    pub fn active(&self) -> bool {
        self.delay_ms > 0.0
            || self.low_cut
            || self.gate.on
            || self.eq
            || self.compressor.on
            || self.limiter.on
    }

    fn filters(&self) -> Vec<Biquad> {
        let mut list = Vec::new();
        if self.low_cut {
            list.push(Biquad::low_cut(self.low_cut_hz));
        }
        if self.eq {
            for (n, b) in self.bands.iter().enumerate().filter(|(_, b)| b.db.abs() > 0.01) {
                list.push(match n {
                    0 => Biquad::shelf(b, false),
                    3 => Biquad::shelf(b, true),
                    _ => Biquad::bell(b),
                });
            }
        }
        list
    }

    /// Effet de l'égaliseur et du coupe-bas à ces fréquences, en décibels.
    pub fn response(&self, hz: impl Iterator<Item = f32>) -> Vec<f32> {
        let filters = self.filters();
        hz.map(|hz| filters.iter().map(|f| f.response(hz)).sum()).collect()
    }
}

/// Ce que retirent la porte, le compresseur et le limiteur, en décibels positifs.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Reduction {
    pub gate: f32,
    pub compressor: f32,
    pub limiter: f32,
}

/// Filtre du second ordre, d'après les formules de Robert Bristow-Johnson. En
/// double précision : dans l'extrême grave, la simple précision souffle.
#[derive(Clone, Copy, Default)]
struct Biquad {
    b: [f64; 3],
    a: [f64; 2],
}

impl Biquad {
    fn new(b: [f64; 3], a: [f64; 3]) -> Self {
        Self { b: b.map(|v| v / a[0]), a: [a[1] / a[0], a[2] / a[0]] }
    }

    fn angle(hz: f32) -> f64 {
        TAU * hz.clamp(10.0, RATE as f32 * 0.45) as f64 / RATE as f64
    }

    fn low_cut(hz: f32) -> Self {
        let (sin, cos) = Self::angle(hz).sin_cos();
        let alpha = sin * std::f64::consts::FRAC_1_SQRT_2;
        let b = (1.0 + cos) / 2.0;
        Self::new([b, -2.0 * b, b], [1.0 + alpha, -2.0 * cos, 1.0 - alpha])
    }

    fn bell(band: &Band) -> Self {
        let (sin, cos) = Self::angle(band.hz).sin_cos();
        let gain = 10f64.powf(band.db as f64 / 40.0);
        let alpha = sin / (2.0 * band.q.max(0.05) as f64);
        Self::new(
            [1.0 + alpha * gain, -2.0 * cos, 1.0 - alpha * gain],
            [1.0 + alpha / gain, -2.0 * cos, 1.0 - alpha / gain],
        )
    }

    fn shelf(band: &Band, high: bool) -> Self {
        let (sin, cos) = Self::angle(band.hz).sin_cos();
        // La même formule sert aux deux bords, au signe du cosinus près.
        let c = if high { -cos } else { cos };
        let g = 10f64.powf(band.db as f64 / 40.0);
        let slope = 2.0 * g.sqrt() * sin * std::f64::consts::FRAC_1_SQRT_2;
        let (up, down) = (g + 1.0, g - 1.0);
        let sign = if high { -1.0 } else { 1.0 };
        Self::new(
            [g * (up - down * c + slope), sign * 2.0 * g * (down - up * c), g * (up - down * c - slope)],
            [up + down * c + slope, sign * -2.0 * (down + up * c), up + down * c - slope],
        )
    }

    fn response(&self, hz: f32) -> f32 {
        let w = Self::angle(hz);
        let power = |c: [f64; 3]| {
            let re = c[0] + c[1] * w.cos() + c[2] * (2.0 * w).cos();
            let im = c[1] * w.sin() + c[2] * (2.0 * w).sin();
            (re * re + im * im).max(1e-20)
        };
        (10.0 * (power(self.b) / power([1.0, self.a[0], self.a[1]])).log10()) as f32
    }
}

/// Rapproche `value` de `goal` en `ms` environ.
fn glide(ms: f32) -> f32 {
    1.0 - (-1000.0 / (ms.max(0.05) * RATE as f32)).exp()
}

/// Échantillons d'avance du limiteur : il baisse avant la crête, jamais après.
const LOOK: usize = 64;

#[derive(Clone)]
struct Peaks {
    line: VecDeque<Frame>,
    /// Gains demandés les plus bas encore à venir : (échantillon, gain) croissants.
    lowest: VecDeque<(u64, f32)>,
    recent: VecDeque<f32>,
    sum: f64,
    held: f32,
    clock: u64,
}

impl Default for Peaks {
    fn default() -> Self {
        Self {
            line: vec![SILENCE; LOOK - 1].into(),
            lowest: VecDeque::new(),
            recent: vec![1.0; LOOK].into(),
            sum: LOOK as f64,
            held: 1.0,
            clock: 0,
        }
    }
}

impl Peaks {
    fn run(&mut self, block: &mut [Frame], ceiling_db: f32) -> f32 {
        let ceiling = 10f32.powf(ceiling_db / 20.0);
        let release = glide(80.0);
        let mut least = 1f32;
        for f in block {
            let peak = f[0].abs().max(f[1].abs());
            let wanted = if peak > ceiling { ceiling / peak } else { 1.0 };
            while self.lowest.back().is_some_and(|l| l.1 >= wanted) {
                self.lowest.pop_back();
            }
            self.lowest.push_back((self.clock, wanted));
            while self.lowest.front().is_some_and(|l| l.0 + LOOK as u64 <= self.clock) {
                self.lowest.pop_front();
            }
            self.clock += 1;
            let floor = self.lowest.front().map_or(1.0, |l| l.1);
            self.held = if floor < self.held { floor } else { self.held + (floor - self.held) * release };
            // Moyenne glissante : le gain descend en pente, et reste assez bas à
            // l'instant de la crête, puisque chaque terme l'est déjà.
            self.recent.push_back(self.held);
            self.sum += self.held as f64 - self.recent.pop_front().unwrap_or(1.0) as f64;
            let gain = (self.sum / LOOK as f64) as f32;
            least = least.min(gain);
            self.line.push_back(*f);
            let out = self.line.pop_front().unwrap_or(SILENCE);
            *f = out.map(|v| (v * gain).clamp(-ceiling, ceiling));
        }
        // Les arrondis de la somme ne s'accumulent pas pendant des jours.
        self.sum = self.recent.iter().map(|v| *v as f64).sum();
        -decibels(least)
    }
}

/// État des traitements d'une tranche.
#[derive(Default)]
pub struct Processor {
    line: VecDeque<Frame>,
    declick: Declick,
    filters: Vec<(Biquad, [[f64; 2]; 2])>,
    /// Niveau vu par la porte, son ouverture et ce qu'il lui reste de maintien.
    gate: (f32, f32, u32),
    /// Baisse actuelle du compresseur, en décibels.
    squeeze: f32,
    peaks: Option<Peaks>,
    pub reduction: Reduction,
}

impl Processor {
    /// Tout sauf le limiteur, avant le fader.
    pub fn run(&mut self, block: &mut [Frame], e: &Effects) {
        self.delay(block, e.delay_ms);
        self.filter(block, e);
        self.reduction.gate = if e.gate.on {
            self.gate(block, &e.gate)
        } else {
            self.gate = (0.0, 1.0, 0);
            0.0
        };
        self.reduction.compressor = if e.compressor.on {
            self.compress(block, &e.compressor)
        } else {
            self.squeeze = 0.0;
            0.0
        };
    }

    /// Après le fader : rien ne dépasse le plafond.
    pub fn limit(&mut self, block: &mut [Frame], l: &Limiter) {
        self.reduction.limiter = if l.on {
            self.peaks.get_or_insert_default().run(block, l.ceiling_db)
        } else {
            self.peaks = None;
            0.0
        };
    }

    fn delay(&mut self, block: &mut [Frame], ms: f32) {
        let wanted = (ms.clamp(0.0, MAX_DELAY_MS) * RATE as f32 / 1000.0) as usize;
        let moved = wanted != self.line.len();
        if !moved && wanted == 0 {
            // Garde le dernier échantillon, au cas où un retard arrive.
            self.declick.run(block, false);
            return;
        }
        if self.line.len() < wanted {
            // Un blanc s'intercale : la suite revient en fondu.
            for (n, f) in self.line.iter_mut().chain(block.iter_mut()).take(240).enumerate() {
                *f = f.map(|v| v * n as f32 / 240.0);
            }
        }
        while self.line.len() < wanted {
            self.line.push_front(SILENCE);
        }
        let extra = self.line.len() - wanted;
        self.line.drain(..extra);
        for f in block.iter_mut() {
            self.line.push_back(*f);
            *f = self.line.pop_front().unwrap_or(SILENCE);
        }
        self.declick.run(block, moved);
    }

    fn filter(&mut self, block: &mut [Frame], e: &Effects) {
        let wanted = e.filters();
        // Un réglage qui bouge garde l'état des filtres : pas de claquement.
        self.filters.resize(wanted.len(), Default::default());
        for ((filter, state), new) in self.filters.iter_mut().zip(wanted) {
            *filter = new;
            let Biquad { b, a } = new;
            for f in block.iter_mut() {
                for (v, z) in f.iter_mut().zip(state.iter_mut()) {
                    let x = *v as f64;
                    let y = b[0] * x + z[0];
                    z[0] = b[1] * x - a[0] * y + z[1];
                    z[1] = b[2] * x - a[1] * y;
                    *v = y as f32;
                }
            }
            for z in state.iter_mut().flatten() {
                // Les nombres minuscules ralentissent le processeur.
                if z.abs() < 1e-20 {
                    *z = 0.0;
                }
            }
        }
    }

    fn gate(&mut self, block: &mut [Frame], g: &Gate) -> f32 {
        const HOLD: u32 = RATE / 12;
        let open = 10f32.powf(g.threshold_db / 20.0);
        // Se referme un peu plus bas qu'il ne s'ouvre, pour ne pas hésiter.
        let close = open * 0.7;
        let (fall, attack, release) = (glide(10.0), glide(1.0), glide(g.release_ms / 3.0));
        let (level, gain, hold) = &mut self.gate;
        for f in block {
            let peak = f[0].abs().max(f[1].abs());
            *level = if peak > *level { peak } else { *level + (peak - *level) * fall };
            if *level > open || *hold > 0 && *level > close {
                *hold = HOLD;
            }
            let (goal, speed) = if *hold > 0 { (1.0, attack) } else { (0.0, release) };
            *hold = hold.saturating_sub(1);
            *gain += (goal - *gain) * speed;
            *f = f.map(|v| v * *gain);
        }
        (-decibels(*gain)).clamp(0.0, 60.0)
    }

    fn compress(&mut self, block: &mut [Frame], c: &Compressor) -> f32 {
        const KNEE: f32 = 6.0;
        let slope = 1.0 - 1.0 / c.ratio.max(1.0);
        let (attack, release) = (glide(c.attack_ms), glide(c.release_ms));
        let mut most = 0f32;
        for f in block {
            let over = decibels(f[0].abs().max(f[1].abs())) - c.threshold_db;
            // Entrée progressive autour du seuil.
            let wanted = match over {
                o if o <= -KNEE / 2.0 => 0.0,
                o if o < KNEE / 2.0 => slope * (o + KNEE / 2.0).powi(2) / (2.0 * KNEE),
                o => slope * o,
            };
            let speed = if wanted > self.squeeze { attack } else { release };
            self.squeeze += (wanted - self.squeeze) * speed;
            most = most.max(self.squeeze);
            let gain = 10f32.powf((c.makeup_db - self.squeeze) / 20.0);
            *f = f.map(|v| v * gain);
        }
        most
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(hz: f32, level: f32, seconds: f32) -> Vec<Frame> {
        let at = |n: usize| (n as f64 * hz as f64 * TAU / RATE as f64).sin() as f32 * level;
        (0..(seconds * RATE as f32) as usize).map(|n| [at(n), at(n)]).collect()
    }

    /// Passe le son par blocs d'une image, comme le moteur.
    fn process(sound: &mut [Frame], e: &Effects) -> Processor {
        let mut p = Processor::default();
        for block in sound.chunks_mut(960) {
            p.run(block, e);
            p.limit(block, &e.limiter);
        }
        p
    }

    fn peak(s: &[Frame]) -> f32 {
        s.iter().map(|f| f[0].abs()).fold(0.0, f32::max)
    }

    #[test]
    fn off_means_untouched() {
        let mut s = tone(440.0, 0.5, 0.5);
        let before = s.clone();
        process(&mut s, &Effects::default());
        assert_eq!(s, before);
        assert!(!Effects::default().active() && Effects::default().voice().active());
    }

    /// Ce que l'on entend est ce que dessine la courbe.
    #[test]
    fn filters_match_the_drawn_curve() {
        let mut e = Effects { eq: true, low_cut: true, ..Default::default() };
        for (b, db) in e.bands.iter_mut().zip([6.0, -9.0, 4.0, -6.0]) {
            b.db = db;
        }
        for hz in [40.0, 80.0, 120.0, 500.0, 1200.0, 3000.0, 8000.0, 15_000.0] {
            let mut s = tone(hz, 0.1, 0.6);
            process(&mut s, &e);
            let measured = 20.0 * (peak(&s[14_400..]) / 0.1).log10();
            let drawn = e.response([hz].into_iter())[0];
            assert!((measured - drawn).abs() < 0.15, "{hz} Hz : {measured:.2} au lieu de {drawn:.2}");
        }
        // Repères connus : −3 dB au coupe-bas, le gain demandé au bord et au centre.
        let one = |e: Effects, hz| e.response([hz].into_iter())[0];
        let cut = Effects { low_cut: true, ..Default::default() };
        assert!((one(cut, 80.0) + 3.0).abs() < 0.1 && one(cut, 20.0) < -23.0);
        let mut bell = Effects { eq: true, ..Default::default() };
        bell.bands[1].db = -9.0;
        assert!((one(bell, 500.0) + 9.0).abs() < 0.01 && one(bell, 8000.0).abs() < 0.1);
        let mut shelf = Effects { eq: true, ..Default::default() };
        shelf.bands[3].db = 6.0;
        assert!((one(shelf, 20_000.0) - 6.0).abs() < 0.3 && one(shelf, 200.0).abs() < 0.1);
    }

    #[test]
    fn compressor_follows_its_ratio() {
        let c = Compressor { on: true, threshold_db: -20.0, ratio: 4.0, ..Default::default() };
        let e = Effects { compressor: c, ..Default::default() };
        // 12 dB au-dessus du seuil, 4:1 : il en reste environ 3.
        let mut s = tone(1000.0, 10f32.powf(-8.0 / 20.0), 1.5);
        let p = process(&mut s, &e);
        let out = 20.0 * peak(&s[48_000..]).log10();
        assert!((-18.0..-15.5).contains(&out), "{out}");
        assert!(p.reduction.compressor > 7.0);
        // Sous le seuil, rien ne change.
        let mut quiet = tone(1000.0, 0.03, 0.5);
        let before = quiet.clone();
        process(&mut quiet, &e);
        assert!(quiet.iter().zip(&before).all(|(a, b)| (a[0] - b[0]).abs() < 1e-4));
    }

    #[test]
    fn gate_closes_on_noise_and_opens_on_voice() {
        let e = Effects { gate: Gate { on: true, ..Default::default() }, ..Default::default() };
        let mut s = tone(300.0, 0.002, 1.0);
        s.extend(tone(300.0, 0.3, 1.0));
        s.extend(tone(300.0, 0.002, 1.5));
        process(&mut s, &e);
        assert!(peak(&s[24_000..47_000]) < 1e-4, "souffle avant");
        assert!(peak(&s[50_000..95_000]) > 0.29, "voix");
        assert!(peak(&s[140_000..]) < 1e-4, "souffle après");
    }

    /// Aucune crête ne passe, même brutale, et le son reste lisse.
    #[test]
    fn limiter_never_lets_a_peak_through() {
        let e = Effects { limiter: Limiter { on: true, ceiling_db: -6.0 }, ..Default::default() };
        let ceiling = 10f32.powf(-6.0 / 20.0);
        let mut s = tone(200.0, 0.3, 0.3);
        s.extend(tone(200.0, 3.0, 0.3));
        for n in (0..s.len()).step_by(3001) {
            s[n] = [5.0, -5.0];
        }
        process(&mut s, &e);
        assert!(peak(&s) <= ceiling + 1e-6, "{}", peak(&s));
        // Le son fort est tenu près du plafond, pas écrasé.
        assert!(peak(&s[20_000..28_000]) > ceiling * 0.9);
        let mut calm = tone(200.0, 0.3, 0.3);
        let before = calm.clone();
        process(&mut calm, &e);
        let same = |n: usize| (calm[n + LOOK - 1][0] - before[n][0]).abs() < 1e-5;
        assert!((0..14_000).all(same), "un son sous le plafond ne change pas");
    }

    #[test]
    fn delay_is_exact_and_can_change_live() {
        let e = Effects { delay_ms: 100.0, ..Default::default() };
        let mut s = vec![SILENCE; 9600];
        s[1060] = [1.0, 0.5];
        process(&mut s, &e);
        assert_eq!(s.iter().position(|f| f[0] > 0.5), Some(5860));
        // On tourne le bouton pendant que ça joue : pas de claquement.
        let mut p = Processor::default();
        let mut s = tone(200.0, 0.5, 2.0);
        for (n, block) in s.chunks_mut(960).enumerate() {
            let delay_ms = [0.0, 37.0, 120.0, 11.0, 0.0][(n / 10).min(4)];
            p.run(block, &Effects { delay_ms, ..Default::default() });
        }
        let step = s.windows(2).map(|w| (w[1][0] - w[0][0]).abs()).fold(0.0, f32::max);
        assert!(step < 0.04, "{step}");
    }
}
