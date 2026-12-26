//! Enregistrement des programmes et des sources : un bouton dans la barre, une fenêtre pour
//! choisir où, comment, et tout lancer ou arrêter d'un coup.
use crate::disk;
use crate::files::{Files, Kind};
use crate::i18n::t;
use crate::session::{Session, View};
use crate::theme;
use eframe::egui::{self, RichText};
use rl_engine::media::{
    Codec, Container, Encoder, Maker, RecordSettings, SOUND_BITS, WAVE_BITS, encoders, nvidia_outdated,
};
use rl_engine::{
    Command, Driver, Engine, InputId, MIXES, Recording, RecordingState, Route, Snapshot, SourceSpec,
    VideoFormat,
};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

/// Place restante en dessous de laquelle on prévient.
const SHORT: Duration = Duration::from_secs(15 * 60);
const REFRESH: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum Quality {
    Light,
    Good,
    Best,
    /// En mégabits par seconde.
    Custom(f32),
}

impl Quality {
    fn label(self) -> &'static str {
        match self {
            Self::Light => t("Légère", "Light"),
            Self::Good => t("Bonne", "Good"),
            Self::Best => t("Montage", "Editing"),
            Self::Custom(_) => t("Débit au choix", "Custom bitrate"),
        }
    }
}

/// Dépend de la machine, pas du projet.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Preferences {
    /// Rien : le dossier des vidéos.
    folder: Option<PathBuf>,
    codec: Codec,
    /// Rien : le meilleur de la machine.
    maker: Option<Maker>,
    quality: Quality,
    container: Container,
    programs: [bool; MIXES],
    /// Sources à part avec leurs réglages, plutôt que telles qu'elles arrivent.
    adjusted: bool,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            folder: None,
            codec: Codec::H264,
            maker: None,
            quality: Quality::Good,
            container: Container::Mp4,
            programs: [true, false],
            adjusted: false,
        }
    }
}

impl Preferences {
    pub fn set_folder(&mut self, folder: PathBuf) {
        self.folder = Some(folder);
    }

    fn folder(&self) -> PathBuf {
        let default = || {
            let videos = dirs::video_dir().or_else(dirs::home_dir).unwrap_or_else(std::env::temp_dir);
            videos.join("Real-Live")
        };
        self.folder.clone().unwrap_or_else(default)
    }

    /// Une plus grande image demande plus de débit, mais pas en proportion.
    fn megabits(&self, format: VideoFormat) -> f32 {
        let base = match self.quality {
            Quality::Custom(m) => return m,
            Quality::Light => 12.0,
            Quality::Good => 25.0,
            Quality::Best => 50.0,
        };
        let pixels = (format.width * format.height) as f64 * format.rate.fps();
        let size = (pixels / (1920.0 * 1080.0 * 50.0)).powf(0.75) as f32;
        (base * size * self.codec.weight()).max(1.0).round()
    }

    fn settings(&self, format: VideoFormat) -> RecordSettings {
        RecordSettings {
            codec: self.codec,
            maker: self.maker,
            megabits: self.megabits(format),
            container: self.container,
        }
    }

    /// Un fichier par programme choisi, et un par source à part.
    fn recordings(&self, format: VideoFormat, session: &Session, now: &str) -> Vec<Recording> {
        let sources = session.iso.iter().filter_map(|id| self.source(format, session, *id, now));
        self.programs(format, session.view, now).into_iter().chain(sources).collect()
    }

    /// Une source, image et son, ou son seul si elle n'a que cela.
    fn source(&self, format: VideoFormat, session: &Session, id: InputId, now: &str) -> Option<Recording> {
        let n = session.items.iter().position(|i| i.id == id)?;
        let item = &session.items[n];
        let settings = (!is_sound(&item.spec)).then(|| self.settings(format));
        let extension = settings.map_or("wav", |s| s.container.extension());
        let name = format!("Real-Live {now} ISO {} {}", n + 1, item.name);
        Some(Recording {
            path: self.folder().join(format!("{}.{extension}", file_name(&name))),
            route: if self.adjusted { Route::Input(id) } else { Route::Clean(id) },
            settings,
        })
    }

    /// Hors double réal, il n'y a qu'un programme.
    fn programs(&self, format: VideoFormat, view: View, now: &str) -> Vec<Recording> {
        let chosen = self.chosen(view);
        let several = chosen.len() > 1 || chosen == [1];
        let file = |n: usize| {
            let program = if several { format!(" P{}", n + 1) } else { String::new() };
            let name = format!("Real-Live {now}{program}.{}", self.container.extension());
            Recording {
                path: self.folder().join(name),
                route: Route::Program(n),
                settings: Some(self.settings(format)),
            }
        };
        chosen.into_iter().map(file).collect()
    }

    fn chosen(&self, view: View) -> Vec<usize> {
        match view {
            View::Single => vec![0],
            _ => (0..MIXES).filter(|n| self.programs[*n]).collect(),
        }
    }
}

/// Un nom accepté par tous les systèmes.
fn file_name(name: &str) -> String {
    let safe = |c: char| if c.is_control() || r#"<>:"/\|?*"#.contains(c) { ' ' } else { c };
    let name: String = name.chars().map(safe).take(120).collect();
    name.split_whitespace().collect::<Vec<_>>().join(" ").trim_end_matches('.').to_string()
}

/// Un micro ou un fichier son : rien à filmer.
fn is_sound(spec: &SourceSpec) -> bool {
    match spec {
        SourceSpec::Capture(c) => c.driver == Driver::Sound,
        SourceSpec::File(f) => Kind::Sound.accepts(f),
        _ => false,
    }
}

fn now() -> String {
    jiff::ZonedDateTime::now().strftime("%Y-%m-%d %Hh%Mm%S").to_string()
}

#[derive(Default)]
pub struct Recorder {
    open: bool,
    /// Ce que le moteur enregistre.
    active: Vec<Recording>,
    /// Derniers fichiers refermés.
    last: Vec<Recording>,
    /// Encodeurs de la machine, une fois essayés.
    encoders: Option<&'static [Encoder]>,
    search: Option<Receiver<&'static [Encoder]>>,
    /// Place libre dans le dossier, et quand on l'a regardée.
    free: Option<(Instant, Option<u64>)>,
}

/// « 1:02:03 ».
pub fn clock(seconds: f64) -> String {
    let s = seconds as u64;
    format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
}

fn size(bytes: u64) -> String {
    match bytes as f64 / 1e9 {
        g if g < 1.0 => format!("{:.0} {}", g * 1e3, t("Mo", "MB")),
        g if g < 10.0 => format!("{g:.1} {}", t("Go", "GB")),
        g => format!("{g:.0} {}", t("Go", "GB")),
    }
}

/// « 45 min », « 12 h ».
fn length(d: Duration) -> String {
    match d.as_secs() / 60 {
        m if m < 120 => format!("{m} min"),
        m => format!("{} h", m / 60),
    }
}

pub fn show_folder(folder: &Path) {
    let program = match std::env::consts::OS {
        "windows" => "explorer",
        "macos" => "open",
        _ => "xdg-open",
    };
    if let Err(e) = std::process::Command::new(program).arg(folder).spawn() {
        log::warn!("{program} : {e}");
    }
}

impl Recorder {
    /// Un fichier au moins est en train de s'écrire.
    pub fn is_running(&self, snap: &Snapshot) -> bool {
        self.active.iter().any(|a| {
            // Une commande toute neuve n'est pas encore dans la photo.
            let state = snap.recordings.iter().find(|r| r.path == a.path).map(|r| &r.state);
            !matches!(state, Some(RecordingState::Failed(_)))
        })
    }

    /// Un problème à montrer sans attendre qu'on ouvre la fenêtre.
    fn has_trouble(&self, snap: &Snapshot, left: Option<Duration>) -> bool {
        let failed = snap.recordings.iter().any(|r| matches!(r.state, RecordingState::Failed(_)));
        failed || self.is_running(snap) && left.is_some_and(|l| l < SHORT)
    }

    pub fn button(&mut self, ui: &mut egui::Ui, snap: &Snapshot, preferences: &Preferences, time: bool) {
        let running = self.is_running(snap);
        let left = if running { self.left(snap.format, preferences, None) } else { None };
        let trouble = self.has_trouble(snap, left);
        let longest = snap.recordings.iter().map(|r| r.seconds).fold(0.0, f64::max);
        let text = if running && time { format!("REC {}", clock(longest)) } else { "REC".into() };
        let mut button = egui::Button::selectable(self.open, text);
        if trouble {
            button = button.fill(theme::WARN.gamma_multiply(0.6));
        } else if running {
            button = button.fill(theme::LIVE);
        }
        let hint = t("Enregistrer le programme et les sources", "Record the program and sources");
        if ui.add(button).on_hover_text(hint).clicked() {
            self.open = !self.open;
            if self.open && self.encoders.is_none() && self.search.is_none() {
                self.search(ui.ctx());
            }
        }
    }

    /// Essayer les cartes prend une seconde : jamais au démarrage, ni ici.
    fn search(&mut self, ctx: &egui::Context) {
        let (tx, rx) = channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(encoders());
            ctx.request_repaint();
        });
        self.search = Some(rx);
    }

    /// Temps d'enregistrement que permet encore le disque.
    /// `session` : pour ce qui serait enregistré, tant que rien ne l'est.
    fn left(
        &mut self,
        f: VideoFormat,
        preferences: &Preferences,
        session: Option<&Session>,
    ) -> Option<Duration> {
        if self.free.is_none_or(|f| f.0.elapsed() > REFRESH) {
            self.free = Some((Instant::now(), disk::free(&preferences.folder())));
        }
        let planned = || session.map(|s| preferences.recordings(f, s, "")).unwrap_or_default();
        let list = if self.active.is_empty() { planned() } else { self.active.clone() };
        let bits = |r: &Recording| match r.settings {
            Some(s) => s.megabits as f64 * 1e6 + SOUND_BITS as f64,
            None => WAVE_BITS as f64,
        };
        let bits: f64 = list.iter().map(bits).sum();
        let free = self.free?.1?;
        (bits > 0.0).then(|| Duration::from_secs_f64(free as f64 * 8.0 / bits))
    }

    /// Lance un nouveau fichier par programme et par source choisis.
    pub fn start(&mut self, engine: &Engine, format: VideoFormat, session: &Session, p: &Preferences) {
        self.free = None;
        self.send(engine, p.recordings(format, session, &now()));
    }

    /// Une source se coche ou se décoche sans toucher aux autres fichiers.
    fn follow(&mut self, engine: &Engine, format: VideoFormat, session: &Session, p: &Preferences) {
        let is = |r: &Recording, id| r.route.input() == Some(id);
        let gone = |r: &Recording| r.route.input().is_some_and(|id| !session.iso.contains(&id));
        let new = session.iso.iter().filter(|id| !self.active.iter().any(|r| is(r, **id)));
        let new: Vec<_> = new.filter_map(|id| p.source(format, session, *id, &now())).collect();
        if new.is_empty() && !self.active.iter().any(gone) {
            return;
        }
        let mut list = self.active.clone();
        list.retain(|r| !gone(r));
        list.extend(new);
        engine.send(Command::Record(list.clone()));
        self.active = list;
    }

    fn send(&mut self, engine: &Engine, list: Vec<Recording>) {
        engine.send(Command::Record(list.clone()));
        self.last = std::mem::replace(&mut self.active, list);
    }

    pub fn window(
        &mut self,
        ctx: &egui::Context,
        engine: &Engine,
        session: &mut Session,
        snap: &Snapshot,
        files: &Files,
        preferences: &mut Preferences,
    ) {
        if let Some(found) = self.search.as_ref().and_then(|s| s.try_recv().ok()) {
            self.encoders = Some(found);
            self.search = None;
        }
        let mut open = self.open;
        egui::Window::new(t("Enregistrement", "Recording"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_pos([420.0, 60.0])
            .show(ctx, |ui| {
                ui.set_width(420.0);
                let running = self.is_running(snap);
                let ready = !preferences.chosen(session.view).is_empty() || !session.iso.is_empty();
                let (text, fill) = match running {
                    true => (t("Arrêter l'enregistrement", "Stop recording"), theme::LIVE),
                    false => (t("Enregistrer", "Record"), theme::CARD),
                };
                let button = egui::Button::new(RichText::new(text).strong()).fill(fill);
                let pressed = ui.add_enabled_ui(running || ready, |ui| ui.add_sized([420.0, 34.0], button));
                if pressed.inner.clicked() {
                    if running {
                        self.free = None;
                        self.send(engine, Vec::new());
                    } else {
                        self.start(engine, snap.format, session, preferences);
                    }
                }
                egui::ScrollArea::vertical().max_height(190.0).show(ui, |ui| self.status(ui, snap));
                ui.separator();
                // En cours de route, changer ces réglages ne vaudrait que pour la suite.
                if !running {
                    self.options(ui, session, snap, files, preferences);
                    ui.separator();
                }
                sources(ui, session, preferences, running);
                self.room(ui, snap.format, session, preferences);
            });
        if !self.active.is_empty() {
            self.follow(engine, snap.format, session, preferences);
        }
        self.open = open;
    }

    fn status(&self, ui: &mut egui::Ui, snap: &Snapshot) {
        if snap.recordings.is_empty() && self.active.is_empty() {
            for r in &self.last {
                let name = r.path.file_name().unwrap_or_default().to_string_lossy();
                let text = format!("{} : {name}", t("Enregistré", "Recorded"));
                ui.add(egui::Label::new(RichText::new(text).color(theme::MUTED)).truncate());
            }
        }
        for r in &snap.recordings {
            let name = r.path.file_name().unwrap_or_default().to_string_lossy();
            ui.add(egui::Label::new(RichText::new(name).strong()).truncate());
            match &r.state {
                RecordingState::Starting => {
                    ui.colored_label(theme::MUTED, t("Préparation de l'encodeur…", "Preparing the encoder…"));
                }
                RecordingState::Finishing => {
                    ui.colored_label(theme::MUTED, t("Fermeture du fichier…", "Closing the file…"));
                }
                RecordingState::Failed(e) => {
                    let text = t("Enregistrement arrêté", "Recording stopped");
                    ui.colored_label(theme::WARN, format!("{text} : {e}"));
                }
                RecordingState::Running => {
                    let mut text = format!("{} · {} · {}", clock(r.seconds), size(r.bytes), r.encoder);
                    if r.files > 1 {
                        text += &format!(" · {} {}", r.files, t("fichiers", "files"));
                    }
                    ui.label(text);
                    if r.lost > 0 {
                        let hint = t(
                            "La carte ou le disque n'a pas suivi : l'image précédente a été répétée, le son est intact.",
                            "The card or the disk could not keep up: the previous frame was repeated, sound is intact.",
                        );
                        let text = t("images répétées", "repeated frames");
                        ui.colored_label(theme::WARN, format!("{} {text}", r.lost)).on_hover_text(hint);
                    }
                }
            }
        }
    }

    fn options(
        &self,
        ui: &mut egui::Ui,
        session: &Session,
        snap: &Snapshot,
        files: &Files,
        p: &mut Preferences,
    ) {
        egui::Grid::new("record").num_columns(2).spacing([16.0, 8.0]).min_row_height(28.0).show(ui, |ui| {
            if session.view != View::Single {
                ui.colored_label(theme::MUTED, t("Quoi", "What"));
                ui.horizontal(|ui| {
                    for (n, on) in p.programs.iter_mut().enumerate() {
                        ui.checkbox(on, format!("{} {}", t("Programme", "Program"), n + 1));
                    }
                });
                ui.end_row();
            }
            ui.colored_label(theme::MUTED, t("Dossier", "Folder"));
            ui.horizontal(|ui| {
                let folder = p.folder().display().to_string();
                if ui.button(t("Changer…", "Change…")).clicked() {
                    files.folder(ui.ctx());
                }
                ui.add(egui::Label::new(&folder).truncate()).on_hover_text(&folder);
            });
            ui.end_row();
            ui.colored_label(theme::MUTED, t("Encodeur", "Encoder"));
            match self.encoders {
                None => _ = ui.colored_label(theme::MUTED, t("Essai des cartes…", "Trying the cards…")),
                Some(found) => encoder(ui, found, p),
            }
            ui.end_row();
            ui.colored_label(theme::MUTED, t("Qualité", "Quality"));
            ui.horizontal(|ui| {
                let custom = match p.quality {
                    q @ Quality::Custom(_) => q,
                    _ => Quality::Custom(p.megabits(snap.format)),
                };
                egui::ComboBox::from_id_salt("quality")
                    .width(130.0)
                    .selected_text(p.quality.label())
                    .show_ui(ui, |ui| {
                        for q in [Quality::Light, Quality::Good, Quality::Best, custom] {
                            ui.selectable_value(&mut p.quality, q, q.label());
                        }
                    });
                match &mut p.quality {
                    Quality::Custom(m) => {
                        ui.add(egui::DragValue::new(m).range(1.0..=400.0).max_decimals(0).suffix(" Mbit/s"));
                    }
                    _ => _ = ui.colored_label(theme::MUTED, format!("{} Mbit/s", p.megabits(snap.format))),
                }
            });
            ui.end_row();
            ui.colored_label(theme::MUTED, t("Fichier", "File"));
            ui.horizontal(|ui| {
                ui.selectable_value(&mut p.container, Container::Mp4, "MP4");
                ui.selectable_value(&mut p.container, Container::Mkv, "MKV");
            });
            ui.end_row();
        });
        if nvidia_warning(self.encoders) {
            let text = t(
                "Le pilote NVIDIA est trop ancien pour encoder : mets-le à jour (version 570 ou plus).",
                "The NVIDIA driver is too old to encode: please update it (version 570 or later).",
            );
            ui.colored_label(theme::WARN, text);
        }
        let software = |e: &Encoder| e.codec == p.codec && e.maker != Maker::Software;
        if p.maker == Some(Maker::Software) || self.encoders.is_some_and(|f| !f.iter().any(software)) {
            let text = t(
                "Encodé par le processeur : à surveiller sur une machine déjà chargée.",
                "Encoded by the processor: keep an eye on it if the machine is already busy.",
            );
            ui.colored_label(theme::MUTED, text);
        }
    }

    fn room(&mut self, ui: &mut egui::Ui, format: VideoFormat, session: &Session, p: &Preferences) {
        let left = self.left(format, p, Some(session));
        ui.horizontal(|ui| {
            let folder = p.folder();
            if ui
                .add_enabled(folder.is_dir(), egui::Button::new(t("Ouvrir le dossier", "Open folder")))
                .clicked()
            {
                show_folder(&folder);
            }
            if let Some(left) = left {
                let color = if left < SHORT { theme::WARN } else { theme::MUTED };
                let text = t("de place sur le disque", "of disk space left");
                ui.colored_label(color, format!("{} {text}", length(left)));
            }
        });
    }
}

/// Sources à enregistrer chacune dans son fichier. Se change aussi en cours de route.
fn sources(ui: &mut egui::Ui, session: &mut Session, p: &mut Preferences, running: bool) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(t("Sources à part (ISO)", "Separate sources (ISO)")).strong());
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let all = |live: bool| {
                let wanted = |i: &&crate::session::Item| !live || matches!(i.spec, SourceSpec::Capture(_));
                session.items.iter().filter(wanted).map(|i| i.id).collect::<Vec<_>>()
            };
            let mut chosen = None;
            if ui.small_button(t("Aucune", "None")).clicked() {
                chosen = Some(Vec::new());
            }
            if ui.small_button(t("Toutes", "All")).clicked() {
                chosen = Some(all(false));
            }
            if ui.small_button(t("En direct", "Live ones")).clicked() {
                chosen = Some(all(true));
            }
            if let Some(list) = chosen {
                session.iso = list;
            }
        });
    });
    let hint = t(
        "Un fichier par source, tous partis à la même image : tout peut se remonter après.",
        "One file per source, all starting on the same frame: everything can be re-edited later.",
    );
    ui.colored_label(theme::MUTED, hint);
    egui::ScrollArea::vertical().max_height(132.0).id_salt("iso").show(ui, |ui| {
        ui.set_width(ui.available_width());
        for (n, item) in session.items.iter().enumerate() {
            let mut on = session.iso.contains(&item.id);
            let text = format!("{}  {}", n + 1, item.name);
            let kind = if is_sound(&item.spec) { t("son", "sound") } else { "" };
            ui.horizontal(|ui| {
                if ui.checkbox(&mut on, text).changed() {
                    match on {
                        true => session.iso.push(item.id),
                        false => session.iso.retain(|i| *i != item.id),
                    }
                }
                ui.colored_label(theme::MUTED, kind);
            });
        }
    });
    if running {
        return;
    }
    ui.horizontal(|ui| {
        let raw = t(
            "Image entière et son d'origine : ni couleurs, ni fond vert, ni calques, ni volume, ni muet.",
            "Whole picture and original sound: no colors, key, layers, volume or mute.",
        );
        ui.radio_value(&mut p.adjusted, false, t("Brutes", "Raw")).on_hover_text(raw);
        let set = t(
            "Comme dans le show, avec les réglages de l'inspecteur.",
            "As in the show, with the inspector settings.",
        );
        ui.radio_value(&mut p.adjusted, true, t("Avec leurs réglages", "With their settings"))
            .on_hover_text(set);
    });
}

fn nvidia_warning(found: Option<&[Encoder]>) -> bool {
    // Tant que l'essai n'est pas fini, la question ferait attendre.
    found.is_some() && nvidia_outdated()
}

fn encoder(ui: &mut egui::Ui, found: &[Encoder], p: &mut Preferences) {
    let has = |codec, maker| found.contains(&Encoder { codec, maker });
    let best = |codec| Maker::ALL.into_iter().find(|m| has(codec, *m));
    // Réglage d'une autre carte, ou d'avant son changement.
    if best(p.codec).is_none() {
        p.codec = Codec::H264;
    }
    if p.maker.is_some_and(|m| !has(p.codec, m)) {
        p.maker = None;
    }
    ui.horizontal(|ui| {
        egui::ComboBox::from_id_salt("codec").width(130.0).selected_text(p.codec.label()).show_ui(ui, |ui| {
            for codec in Codec::ALL {
                ui.add_enabled_ui(best(codec).is_some(), |ui| {
                    ui.selectable_value(&mut p.codec, codec, codec.label())
                        .on_disabled_hover_text(t("Pas sur cette machine", "Not on this machine"));
                });
            }
        });
        let automatic = format!("{} ({})", t("Auto", "Auto"), best(p.codec).map_or("—", Maker::label));
        let text = p.maker.map_or(automatic.clone(), |m| m.label().into());
        egui::ComboBox::from_id_salt("maker").width(130.0).selected_text(text).show_ui(ui, |ui| {
            ui.selectable_value(&mut p.maker, None, automatic);
            for maker in Maker::ALL.into_iter().filter(|m| has(p.codec, *m)) {
                ui.selectable_value(&mut p.maker, Some(maker), maker.label());
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::Item;

    fn session(view: View) -> Session {
        Session { view, ..Default::default() }
    }

    #[test]
    fn sources_get_a_readable_name() {
        let p = Preferences { folder: Some("/films".into()), ..Default::default() };
        let mut s = session(View::Single);
        let item = |id, name: &str, spec| {
            let config = rl_engine::InputConfig::default();
            Item { id: InputId(id), spec, name: name.into(), config }
        };
        s.items = vec![
            item(4, "Caméra : scène / jardin?", SourceSpec::Bars),
            item(9, "Voix", SourceSpec::File("/sons/voix.WAV".into())),
        ];
        s.iso = vec![InputId(9), InputId(4), InputId(77)];
        let list = p.recordings(VideoFormat::default(), &s, "J");
        let names: Vec<_> = list.iter().map(|r| r.path.file_name().unwrap().to_str().unwrap()).collect();
        assert_eq!(
            names,
            ["Real-Live J.mp4", "Real-Live J ISO 2 Voix.wav", "Real-Live J ISO 1 Caméra scène jardin.mp4"]
        );
        assert_eq!(list[1].settings, None);
        assert_eq!(list[2].route, Route::Clean(InputId(4)));
    }

    #[test]
    fn files_are_named_after_their_program() {
        let mut p = Preferences { folder: Some("/films".into()), ..Default::default() };
        let names = |p: &Preferences, view| -> Vec<String> {
            let list = p.recordings(VideoFormat::default(), &session(view), "2026-12-26 21h30m05");
            list.iter().map(|r| r.path.file_name().unwrap().to_string_lossy().into_owned()).collect()
        };
        assert_eq!(names(&p, View::Single), ["Real-Live 2026-12-26 21h30m05.mp4"]);
        p.programs = [false, true];
        // La seconde réal n'existe pas dans cette vue.
        assert_eq!(names(&p, View::Single), ["Real-Live 2026-12-26 21h30m05.mp4"]);
        assert_eq!(names(&p, View::Full), ["Real-Live 2026-12-26 21h30m05 P2.mp4"]);
        p.programs = [true, true];
        assert_eq!(names(&p, View::Programs).len(), 2);
    }

    #[test]
    fn bitrate_follows_format_and_codec() {
        let mut p = Preferences::default();
        assert_eq!(p.megabits(VideoFormat::new(1920, 1080, 50, 1)), 25.0);
        assert_eq!(p.megabits(VideoFormat::new(3840, 2160, 50, 1)), 71.0);
        p.codec = Codec::Av1;
        assert_eq!(p.megabits(VideoFormat::new(1920, 1080, 50, 1)), 13.0);
        p.quality = Quality::Custom(80.0);
        assert_eq!(p.megabits(VideoFormat::new(1280, 720, 25, 1)), 80.0);
    }

    #[test]
    fn times_read_well() {
        assert_eq!(clock(3723.9), "1:02:03");
        assert_eq!(length(Duration::from_secs(119 * 60)), "119 min");
        assert_eq!(length(Duration::from_secs(5 * 3600 + 59)), "5 h");
    }
}
