//! Minuteur : décompte, chronomètre, compte à rebours vers une heure et horloge.
//! Il compte ici, au rythme du moteur ; son image se dessine dans un autre fil,
//! et seulement quand elle change.
use crate::face;
use crossbeam_channel::{Receiver, Sender, unbounded};
use rl_gpu::{Compositor, Matrix, PixelLayout, Plane, SourceTexture, VideoImage};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum TimerKind {
    /// Part d'une durée et descend.
    #[default]
    Down,
    /// Chronomètre.
    Up,
    /// Descend jusqu'à une date, lue sur l'horloge de l'ordinateur.
    Until,
    /// L'heure qu'il est.
    Clock,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum TimerFormat {
    /// Les heures et les jours n'apparaissent que s'il en faut.
    #[default]
    Auto,
    /// `0:05:00`
    Hours,
    /// `65:00`
    Minutes,
    /// `300`
    Seconds,
}

/// Devant le temps dépassé.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Sign {
    #[default]
    Minus,
    Plus,
    None,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Face {
    #[default]
    Modern,
    Condensed,
    /// Afficheur à sept segments.
    Digital,
}

/// Ce que peignent les couleurs d'état.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Paint {
    #[default]
    Text,
    Background,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Backdrop {
    /// Toute l'image.
    #[default]
    Whole,
    /// Une étiquette autour du texte ; le reste est transparent.
    Label,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Timer {
    pub kind: TimerKind,
    /// Décompte : la durée. Chronomètre : le temps accordé, zéro pour aucun.
    pub seconds: u32,
    /// Date visée, en secondes depuis 1970.
    pub target: i64,
    /// Continue de compter après zéro ; sinon il s'y arrête.
    pub overtime: bool,
    pub sign: Sign,
    /// Démarre en arrivant à l'antenne.
    pub auto: bool,
    /// À zéro, l'aperçu passe à l'antenne.
    pub next: bool,
    /// Couleur selon le temps qui reste.
    pub colors: bool,
    pub paint: Paint,
    pub fine: [u8; 3],
    pub late: [u8; 3],
    /// Dernières secondes signalées par `soon` ; zéro pour jamais.
    pub warning: u32,
    pub soon: [u8; 3],
    /// Clignote une fois le temps écoulé.
    pub blink: bool,
    /// Sans couleurs d'état.
    pub text: [u8; 3],
    pub background: [u8; 3],
    /// 0 transparent, 1 opaque.
    pub opacity: f32,
    pub backdrop: Backdrop,
    pub shadow: bool,
    pub face: Face,
    /// Hauteur des chiffres, en part de l'image.
    pub size: f32,
    /// Place dans l'image : 0 en haut à gauche, 1 en bas à droite.
    pub place: [f32; 2],
    pub format: TimerFormat,
    pub tenths: bool,
    /// Lettre des jours : « j ».
    pub day: char,
    pub title: String,
    /// À la place des chiffres, arrivé à zéro.
    pub end: String,
}

impl Default for Timer {
    fn default() -> Self {
        Self {
            kind: TimerKind::Down,
            seconds: 15 * 60,
            target: 0,
            overtime: true,
            sign: Sign::Minus,
            auto: false,
            next: false,
            colors: true,
            paint: Paint::Text,
            fine: [48, 209, 88],
            late: [255, 59, 48],
            warning: 0,
            soon: [255, 159, 10],
            blink: false,
            text: [255; 3],
            background: [0; 3],
            opacity: 1.0,
            backdrop: Backdrop::Whole,
            shadow: false,
            face: Face::Modern,
            size: 0.3,
            place: [0.5; 2],
            format: TimerFormat::Auto,
            tenths: false,
            day: 'j',
            title: String::new(),
            end: String::new(),
        }
    }
}

/// Où en est un minuteur : de quoi le remettre en route après une chute.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TimerState {
    pub running: bool,
    /// Temps passé en marche, en secondes.
    pub elapsed: f64,
    /// Ajouté ou retiré à la main.
    pub extra: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TimerOrder {
    /// Retour au départ, à l'arrêt.
    Reset,
    /// Donne ou retire du temps, en secondes.
    Add(f64),
    Set(TimerState),
}

/// Où en est le temps, pour choisir la couleur.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Fine,
    Soon,
    Late,
}

/// Publié à chaque image pour l'interface.
#[derive(Clone, Debug, PartialEq)]
pub struct TimerStatus {
    pub state: TimerState,
    pub text: Arc<str>,
    pub stage: Stage,
}

impl Timer {
    /// Temps à montrer : ce qui reste, ou ce qui est passé pour un chronomètre.
    fn value(&self, s: &TimerState, now: f64) -> f64 {
        match self.kind {
            TimerKind::Down => self.seconds as f64 + s.extra - s.elapsed,
            TimerKind::Up => (s.elapsed + s.extra).max(0.0),
            TimerKind::Until => self.target as f64 - now,
            TimerKind::Clock => now,
        }
    }

    /// Ce qui reste avant la fin, s'il y en a une.
    fn left(&self, value: f64) -> Option<f64> {
        match self.kind {
            TimerKind::Down | TimerKind::Until => Some(value),
            TimerKind::Up if self.seconds > 0 => Some(self.seconds as f64 - value),
            _ => None,
        }
    }

    fn stage(&self, value: f64) -> Stage {
        match self.left(value) {
            Some(l) if l <= 0.0 => Stage::Late,
            Some(l) if l <= self.warning as f64 => Stage::Soon,
            _ => Stage::Fine,
        }
    }

    fn stops_at_the_end(&self) -> bool {
        !self.overtime && self.left(0.0).is_some()
    }

    /// Le temps en toutes lettres. Un décompte montre zéro pile à la fin : une
    /// seconde entamée y compte entière.
    fn write(&self, value: f64) -> String {
        if self.kind == TimerKind::Clock {
            return clock(value);
        }
        let step = if self.tenths { 10.0 } else { 1.0 };
        let down = self.kind != TimerKind::Up;
        // Le temps s'additionne image par image : une poussière de seconde ne compte pas.
        let steps = value * step;
        let steps = if down { (steps - 1e-6).ceil() } else { (steps + 1e-6).floor() } as i64;
        let late = steps < 0 || !down && self.seconds > 0 && value > self.seconds as f64;
        let sign = match self.sign {
            _ if !late || !down => "",
            Sign::Minus => "-",
            Sign::Plus => "+",
            Sign::None => "",
        };
        let steps = steps.unsigned_abs();
        let (whole, part) = (steps / step as u64, steps % step as u64);
        let (h, m, s) = (whole / 3600, whole / 60 % 60, whole % 60);
        let tenths = if self.tenths { format!(".{part}") } else { String::new() };
        let digits = match self.format {
            TimerFormat::Auto if h >= 24 => {
                format!("{}{} {:02}:{m:02}:{s:02}", h / 24, self.day, h % 24)
            }
            TimerFormat::Auto if h > 0 => format!("{h}:{m:02}:{s:02}"),
            TimerFormat::Auto => format!("{m}:{s:02}"),
            TimerFormat::Hours => format!("{h}:{m:02}:{s:02}"),
            TimerFormat::Minutes => format!("{:02}:{s:02}", whole / 60),
            TimerFormat::Seconds => format!("{whole}"),
        };
        format!("{sign}{digits}{tenths}")
    }
}

fn clock(now: f64) -> String {
    let time = jiff::Timestamp::from_second(now as i64).unwrap_or_default();
    time.to_zoned_datetime(jiff::tz::TimeZone::system()).strftime("%H:%M:%S").to_string()
}

fn now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())
}

/// Une image demandée au dessinateur.
#[derive(Clone, PartialEq)]
pub(crate) struct Drawing {
    pub size: (u32, u32),
    pub text: Arc<str>,
    /// Encre et fond ; opacité du fond.
    pub ink: [u8; 3],
    pub background: [u8; 3],
    /// Le texte clignote : fond seul.
    pub empty: bool,
    pub look: Arc<Timer>,
}

struct Drawn {
    size: (u32, u32),
    pixels: Vec<u8>,
}

/// Un minuteur en marche.
pub(crate) struct Running {
    spec: Arc<Timer>,
    state: TimerState,
    text: Arc<str>,
    stage: Stage,
    last: Option<Drawing>,
    ask: Sender<Drawing>,
    drawn: Receiver<Drawn>,
    fresh: Option<Drawn>,
    aspect: f32,
    /// Secondes depuis la fin, pour clignoter.
    after: f64,
}

impl Running {
    pub fn new(spec: Timer) -> Self {
        let (ask, asked) = unbounded::<Drawing>();
        let (tx, drawn) = unbounded();
        let draw = move || {
            while let Ok(first) = asked.recv() {
                // En retard : seule la dernière image compte.
                let d = asked.try_iter().last().unwrap_or(first);
                let pixels = face::draw(&d);
                if tx.send(Drawn { size: d.size, pixels }).is_err() {
                    return;
                }
            }
        };
        if let Err(e) = std::thread::Builder::new().name("minuteur".into()).spawn(draw) {
            log::error!("minuteur : {e}");
        }
        let mut this = Self {
            spec: Arc::new(spec),
            state: TimerState::default(),
            text: "".into(),
            stage: Stage::Fine,
            last: None,
            ask,
            drawn,
            fresh: None,
            aspect: 16.0 / 9.0,
            after: 0.0,
        };
        this.update(now());
        this
    }

    /// Change ses réglages sans l'arrêter.
    pub fn set(&mut self, spec: Timer) {
        self.spec = Arc::new(spec);
    }

    pub fn play(&mut self, on: bool) {
        if matches!(self.spec.kind, TimerKind::Down | TimerKind::Up) {
            // Arrêté à la fin : le relancer repart du début.
            if on && self.stage == Stage::Late && self.spec.stops_at_the_end() {
                self.state = TimerState::default();
            }
            self.state.running = on;
        }
    }

    pub fn order(&mut self, order: TimerOrder) {
        match order {
            TimerOrder::Reset => self.state = TimerState::default(),
            TimerOrder::Add(s) => self.state.extra += s,
            TimerOrder::Set(state) => self.state = state,
        }
    }

    pub fn starts_on_air(&self) -> bool {
        self.spec.auto
    }

    /// Vrai si le temps vient de s'écouler et qu'il faut passer à la suite.
    pub fn advance(&mut self, dt: f64, size: (u32, u32)) -> bool {
        if self.state.running {
            self.state.elapsed += dt;
        }
        let before = self.stage;
        self.update(now());
        self.after = if self.stage == Stage::Late { self.after + dt } else { 0.0 };
        self.redraw(size);
        while let Ok(d) = self.drawn.try_recv() {
            self.fresh = Some(d);
        }
        self.spec.next && before != Stage::Late && self.stage == Stage::Late
    }

    fn update(&mut self, now: f64) {
        let spec = &self.spec;
        let mut value = spec.value(&self.state, now);
        let left = spec.left(value);
        if spec.stops_at_the_end() && left.is_some_and(|l| l <= 0.0) {
            // Arrêté pile à la fin : lui rendre du temps le fait repartir de là.
            if spec.kind != TimerKind::Until {
                self.state.elapsed += left.unwrap_or(0.0);
            }
            value = if spec.kind == TimerKind::Up { spec.seconds as f64 } else { 0.0 };
        }
        self.stage = spec.stage(value);
        let ended = self.stage == Stage::Late && !spec.end.is_empty() && spec.stops_at_the_end();
        let text = if ended { spec.end.clone() } else { spec.write(value) };
        if *self.text != *text {
            self.text = text.into();
        }
    }

    fn redraw(&mut self, size: (u32, u32)) {
        let spec = &self.spec;
        let (mut ink, mut background) = (spec.text, spec.background);
        if spec.colors && spec.kind != TimerKind::Clock {
            let color = match self.stage {
                Stage::Fine => spec.fine,
                Stage::Soon => spec.soon,
                Stage::Late => spec.late,
            };
            match spec.paint {
                Paint::Text => ink = color,
                Paint::Background => background = color,
            }
        }
        let empty = spec.blink && self.stage == Stage::Late && self.after % 1.0 >= 0.6;
        let look = self.spec.clone();
        let wanted = Drawing { size, text: self.text.clone(), ink, background, empty, look };
        if self.last.as_ref() != Some(&wanted) && self.ask.send(wanted.clone()).is_ok() {
            self.last = Some(wanted);
        }
    }

    pub fn upload(&mut self, texture: &mut Option<SourceTexture>, comp: &Compositor) {
        let Some(d) = self.fresh.take() else { return };
        let (width, height) = d.size;
        self.aspect = width as f32 / height as f32;
        let plane = Plane { data: &d.pixels, stride: width * 4 };
        let image = VideoImage {
            width,
            height,
            layout: PixelLayout::Rgba,
            planes: [Some(plane), None, None],
            matrix: Matrix::Bt709,
            full_range: true,
        };
        SourceTexture::upload(texture, comp, &image);
    }

    pub fn aspect(&self) -> f32 {
        self.aspect
    }

    pub fn status(&self) -> TimerStatus {
        TimerStatus { state: self.state, text: self.text.clone(), stage: self.stage }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn timer(kind: TimerKind, seconds: u32) -> Timer {
        Timer { kind, seconds, ..Default::default() }
    }

    fn at(t: &Timer, value: f64) -> String {
        t.write(value)
    }

    #[test]
    fn a_countdown_reads_zero_exactly_at_the_end() {
        let mut t = timer(TimerKind::Down, 900);
        let texts = [900.0, 899.99, 899.0, 0.02, 0.0, -0.98, -1.0, -61.5].map(|v| at(&t, v));
        assert_eq!(texts, ["15:00", "15:00", "14:59", "0:01", "0:00", "0:00", "-0:01", "-1:01"]);
        t.sign = Sign::Plus;
        assert_eq!(at(&t, -61.5), "+1:01");
        t.tenths = true;
        assert_eq!([at(&t, 9.96), at(&t, 0.0), at(&t, -0.35)], ["0:10.0", "0:00.0", "+0:00.3"]);
        // Cinquante images par seconde pendant un quart d'heure : la poussière ne se voit pas.
        let sum: f64 = (0..45_000).map(|_| 0.02).sum();
        assert_eq!(at(&timer(TimerKind::Down, 900), 900.0 - sum), "0:00");
    }

    #[test]
    fn long_times_stay_readable() {
        let mut t = timer(TimerKind::Until, 0);
        let long = 2.0 * 86_400.0 + 3.0 * 3600.0 + 65.0;
        assert_eq!(at(&t, long), "2j 03:01:05");
        assert_eq!(at(&t, 3600.0), "1:00:00");
        t.format = TimerFormat::Minutes;
        assert_eq!(at(&t, 3900.0), "65:00");
        t.format = TimerFormat::Seconds;
        assert_eq!(at(&t, 3900.0), "3900");
        t.format = TimerFormat::Hours;
        assert_eq!(at(&t, 5.0), "0:00:05");
    }

    /// Fait tourner `seconds` secondes et rend le texte et l'état.
    fn run(r: &mut Running, seconds: f64) -> (String, Stage) {
        for _ in 0..(seconds * 50.0).round() as u32 {
            r.advance(0.02, (64, 36));
        }
        (r.text.to_string(), r.stage)
    }

    #[test]
    fn overtime_can_be_counted_or_not() {
        let mut r = Running::new(Timer { warning: 2, ..timer(TimerKind::Down, 5) });
        assert_eq!(run(&mut r, 3.0), ("0:05".into(), Stage::Fine), "il attend le départ");
        r.play(true);
        assert_eq!(run(&mut r, 2.5), ("0:03".into(), Stage::Fine));
        assert_eq!(run(&mut r, 1.0), ("0:02".into(), Stage::Soon));
        assert_eq!(run(&mut r, 3.0), ("-0:01".into(), Stage::Late));
        r.order(TimerOrder::Add(60.0));
        assert_eq!(run(&mut r, 0.02), ("0:59".into(), Stage::Fine));
        r.order(TimerOrder::Reset);
        assert_eq!(run(&mut r, 1.0), ("0:05".into(), Stage::Fine));

        let stop = Timer { overtime: false, end: "FIN".into(), next: true, ..timer(TimerKind::Down, 5) };
        let mut r = Running::new(stop.clone());
        r.play(true);
        let over = (0..500).filter(|_| r.advance(0.02, (64, 36))).count();
        assert_eq!((over, &*r.text, r.stage), (1, "FIN", Stage::Late));
        r.play(true);
        assert_eq!(run(&mut r, 1.0).0, "0:04", "relancé, il repart du début");
        run(&mut r, 10.0);
        // Une minute rendue après dix secondes d'attente : c'est bien une minute.
        r.order(TimerOrder::Add(60.0));
        assert_eq!(run(&mut r, 0.02).0, "1:00");
    }

    #[test]
    fn a_stopwatch_turns_red_past_its_limit() {
        let mut r = Running::new(timer(TimerKind::Up, 2));
        r.play(true);
        assert_eq!(run(&mut r, 1.5), ("0:01".into(), Stage::Fine));
        assert_eq!(run(&mut r, 1.6), ("0:03".into(), Stage::Late));
        let mut free = Running::new(timer(TimerKind::Up, 0));
        free.play(true);
        assert_eq!(run(&mut free, 5.0), ("0:05".into(), Stage::Fine));
        free.play(false);
        assert_eq!(run(&mut free, 5.0).0, "0:05");
    }

    #[test]
    fn a_date_is_read_on_the_clock() {
        let t = |ahead: i64, overtime| Timer {
            target: now() as i64 + ahead,
            overtime,
            ..timer(TimerKind::Until, 0)
        };
        let mut r = Running::new(t(100, true));
        // Le temps du moteur n'y fait rien, et il n'y a rien à lancer.
        r.play(true);
        assert!(["1:40", "1:39"].contains(&run(&mut r, 50.0).0.as_str()));
        assert!(!r.state.running);
        assert_eq!(run(&mut Running::new(t(-65, true)), 0.02).1, Stage::Late);
        assert_eq!(run(&mut Running::new(t(-65, false)), 0.02).0, "0:00");
    }

    #[test]
    fn it_is_drawn_only_when_it_changes() {
        let mut r = Running::new(timer(TimerKind::Down, 60));
        r.play(true);
        let mut last = None;
        let mut changes = 0;
        for _ in 0..500 {
            r.advance(0.02, (64, 36));
            let now = r.last.as_ref().map(|d| d.text.clone());
            changes += (now != last) as u32;
            last = now;
        }
        assert!((10..=12).contains(&changes), "{changes}");
    }
}
