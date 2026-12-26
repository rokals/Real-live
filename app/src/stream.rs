//! Streams : une ligne par destination, à lancer et à arrêter d'un clic. Les
//! clés restent sur la machine, jamais dans un projet.
use crate::i18n::t;
use crate::icons::{self, Icon};
use crate::record::clock;
use crate::session::{Session, View};
use crate::theme;
use eframe::egui::{self, RichText, vec2};
use rl_engine::media::{Address, LinkState, LinkStatus, Maker, StreamSettings};
use rl_engine::{Command, Engine, MIXES, Route, Snapshot, Streaming};
use serde::{Deserialize, Serialize};

const MAX: usize = 6;

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
enum Service {
    #[default]
    YouTube,
    Twitch,
    Facebook,
    /// Tout autre serveur RTMP.
    Rtmp,
    Srt,
}

impl Service {
    const ALL: [Self; 5] = [Self::YouTube, Self::Twitch, Self::Facebook, Self::Rtmp, Self::Srt];

    fn label(self) -> &'static str {
        match self {
            Self::YouTube => "YouTube",
            Self::Twitch => "Twitch",
            Self::Facebook => "Facebook",
            Self::Rtmp => t("Autre (RTMP)", "Other (RTMP)"),
            Self::Srt => "SRT",
        }
    }

    /// Adresse connue d'avance ; il ne manque que la clé.
    fn server(self) -> Option<&'static str> {
        match self {
            Self::YouTube => Some("rtmps://a.rtmps.youtube.com:443/live2"),
            Self::Twitch => Some("rtmps://live.twitch.tv:443/app"),
            Self::Facebook => Some("rtmps://live-api-s.facebook.com:443/rtmp"),
            Self::Rtmp | Self::Srt => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Destination {
    id: u32,
    service: Service,
    server: String,
    /// Clé RTMP, ou identifiant de flux SRT.
    key: String,
    passphrase: String,
    /// Réserve pour rattraper les pertes du réseau, en millisecondes.
    latency: u32,
    /// Attend l'appel au lieu d'appeler.
    listens: bool,
    program: usize,
    /// Jamais relancé tout seul au démarrage.
    #[serde(skip)]
    on: bool,
}

impl Default for Destination {
    fn default() -> Self {
        Self {
            id: 0,
            service: Service::default(),
            server: String::new(),
            key: String::new(),
            passphrase: String::new(),
            latency: 200,
            listens: false,
            program: 0,
            on: false,
        }
    }
}

impl Destination {
    /// Ce qui manque pour partir, ou l'adresse complète.
    fn address(&self) -> Result<Address, &'static str> {
        let (server, key) = (self.server.trim(), self.key.trim());
        if self.service == Service::Srt {
            return self.srt(server, key);
        }
        match self.service.server() {
            Some(_) if key.is_empty() => Err(t("Colle la clé de stream.", "Paste the stream key.")),
            Some(s) => Ok(Address::rtmp(self.id, s, key)),
            None if server.starts_with("rtmp://") || server.starts_with("rtmps://") => {
                Ok(Address::rtmp(self.id, server, key))
            }
            None => Err(t(
                "L'adresse doit commencer par rtmp:// ou rtmps://.",
                "The address must start with rtmp:// or rtmps://.",
            )),
        }
    }

    fn srt(&self, server: &str, key: &str) -> Result<Address, &'static str> {
        let place = server.trim_start_matches("srt://");
        // « :9000 » suffit pour attendre un appel.
        let place = if place.starts_with(':') { format!("0.0.0.0{place}") } else { place.to_string() };
        let port = place.split('?').next().and_then(|p| p.rsplit_once(':')).map(|p| p.1.parse::<u16>());
        if !matches!(port, Some(Ok(1..))) {
            return Err(t(
                "Il faut une adresse et un port, comme 192.168.1.20:9000.",
                "An address and a port are needed, like 192.168.1.20:9000.",
            ));
        }
        let secret = self.passphrase.trim();
        if !secret.is_empty() && !(10..=79).contains(&secret.len()) {
            return Err(t(
                "Le mot de passe SRT demande 10 à 79 caractères.",
                "The SRT passphrase needs 10 to 79 characters.",
            ));
        }
        let mode = if self.listens { "listener" } else { "caller" };
        let mut options = vec![
            ("mode".to_string(), mode.to_string()),
            ("latency".into(), (self.latency as u64 * 1000).to_string()),
        ];
        if !key.is_empty() {
            options.push(("streamid".into(), key.into()));
        }
        if !secret.is_empty() {
            options.push(("passphrase".into(), secret.into()));
        }
        Ok(Address { id: self.id, url: format!("srt://{place}"), options })
    }
}

/// Dépend de la machine, pas du projet.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Preferences {
    destinations: Vec<Destination>,
    kilobits: u32,
    /// Hauteur envoyée ; rien : celle du programme.
    height: Option<u32>,
    maker: Option<Maker>,
}

impl Default for Preferences {
    fn default() -> Self {
        // Ce qu'acceptent toutes les plateformes, 4K ou non.
        Self { destinations: Vec::new(), kilobits: 6000, height: Some(1080), maker: None }
    }
}

impl Preferences {
    /// Destinations en cours, par numéro.
    pub fn running(&self) -> Vec<u32> {
        self.destinations.iter().filter(|d| d.on).map(|d| d.id).collect()
    }

    /// Relance celles-ci après une chute.
    pub fn restart(&mut self, list: &[u32]) {
        self.destinations.iter_mut().for_each(|d| d.on = list.contains(&d.id));
    }

    /// Un encodage par programme, pour toutes ses destinations.
    fn streams(&self) -> Vec<Streaming> {
        let stream = |n| {
            let on = self.destinations.iter().filter(|d| d.on && d.program == n);
            Streaming {
                route: Route::Program(n),
                settings: StreamSettings { maker: self.maker, kilobits: self.kilobits },
                height: self.height,
                to: on.filter_map(|d| d.address().ok()).collect(),
            }
        };
        (0..MIXES).map(stream).filter(|s| !s.to.is_empty()).collect()
    }
}

#[derive(Default)]
pub struct Streams {
    open: bool,
    sent: Vec<Streaming>,
}

fn link(snap: &Snapshot, id: u32) -> Option<&LinkStatus> {
    snap.streams.iter().flat_map(|s| &s.links).find(|l| l.id == id)
}

impl Streams {
    pub fn is_running(&self) -> bool {
        !self.sent.is_empty()
    }

    pub fn button(&mut self, ui: &mut egui::Ui, snap: &Snapshot, time: bool) {
        let links = || snap.streams.iter().flat_map(|s| &s.links);
        let longest =
            links().filter_map(|l| if let LinkState::Live(t) = l.state { Some(t) } else { None }).max();
        let trouble = snap.streams.iter().any(|s| s.error.is_some())
            || links().any(|l| matches!(l.state, LinkState::Retrying(..)));
        let text = match longest.filter(|_| time && self.is_running()) {
            Some(s) => format!("STREAM {}", clock(s as f64)),
            None => "STREAM".into(),
        };
        let mut button = egui::Button::selectable(self.open, text);
        if self.is_running() && trouble {
            button = button.fill(theme::WARN.gamma_multiply(0.6));
        } else if longest.is_some() && self.is_running() {
            button = button.fill(theme::LIVE);
        }
        let hint = t("Diffuser en ligne", "Stream online");
        if ui.add(button).on_hover_text(hint).clicked() {
            self.open = !self.open;
        }
    }

    pub fn window(
        &mut self,
        ctx: &egui::Context,
        engine: &Engine,
        session: &Session,
        snap: &Snapshot,
        p: &mut Preferences,
    ) {
        let mut open = self.open;
        egui::Window::new("Stream")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_pos([420.0, 60.0])
            .show(ctx, |ui| {
                ui.set_width(520.0);
                self.rows(ui, session, snap, p);
                ui.separator();
                options(ui, snap, p);
            });
        self.open = open;
        let streams = p.streams();
        if streams != self.sent {
            engine.send(Command::Stream(streams.clone()));
            self.sent = streams;
        }
    }

    fn rows(&self, ui: &mut egui::Ui, session: &Session, snap: &Snapshot, p: &mut Preferences) {
        if p.destinations.is_empty() {
            let hint = t(
                "Ajoute une plateforme, colle sa clé de stream, puis lance.",
                "Add a platform, paste its stream key, then go live.",
            );
            ui.colored_label(theme::MUTED, hint);
        }
        let mut removed = None;
        for (n, d) in p.destinations.iter_mut().enumerate() {
            ui.push_id(d.id, |ui| {
                if row(ui, d, session, snap) {
                    removed = Some(n);
                }
            });
            ui.add_space(6.0);
        }
        if let Some(n) = removed {
            p.destinations.remove(n);
        }
        let add = egui::Button::new(t("+ Destination", "+ Destination"));
        if ui.add_enabled(p.destinations.len() < MAX, add).clicked() {
            let id = (1..).find(|id| p.destinations.iter().all(|d| d.id != *id)).unwrap_or(1);
            p.destinations.push(Destination { id, ..Default::default() });
        }
    }
}

/// Une destination ; vrai s'il faut la retirer.
fn row(ui: &mut egui::Ui, d: &mut Destination, session: &Session, snap: &Snapshot) -> bool {
    let missing = d.address().err();
    let mut remove = false;
    ui.horizontal(|ui| {
        let (text, fill) = match d.on {
            true => (t("Arrêter", "Stop"), theme::LIVE),
            false => (t("Lancer", "Go live"), theme::CARD),
        };
        let button = egui::Button::new(RichText::new(text).strong()).fill(fill).min_size(vec2(84.0, 28.0));
        let pressed = ui.add_enabled(d.on || missing.is_none(), button);
        if pressed.on_disabled_hover_text(missing.unwrap_or_default()).clicked() {
            d.on = !d.on;
        }
        // Changer d'adresse en ligne couperait le stream.
        ui.add_enabled_ui(!d.on, |ui| {
            egui::ComboBox::from_id_salt("service").width(130.0).selected_text(d.service.label()).show_ui(
                ui,
                |ui| {
                    for s in Service::ALL {
                        ui.selectable_value(&mut d.service, s, s.label());
                    }
                },
            );
            if session.view != View::Single || d.program > 0 {
                let name = |n: usize| format!("{} {}", t("Programme", "Program"), n + 1);
                egui::ComboBox::from_id_salt("program").width(130.0).selected_text(name(d.program)).show_ui(
                    ui,
                    |ui| {
                        for n in 0..MIXES {
                            ui.selectable_value(&mut d.program, n, name(n));
                        }
                    },
                );
            }
            remove = icons::button(ui, Icon::Cross, theme::MUTED, t("Retirer", "Remove")).clicked();
        });
    });
    ui.add_enabled_ui(!d.on, |ui| fields(ui, d));
    if d.on {
        state(ui, d, snap);
    } else if let Some(m) = missing.filter(|_| !d.key.is_empty() || !d.server.is_empty()) {
        ui.colored_label(theme::WARN, m);
    }
    remove
}

fn fields(ui: &mut egui::Ui, d: &mut Destination) {
    let secret = |ui: &mut egui::Ui, text: &mut String, hint, width| {
        ui.add(egui::TextEdit::singleline(text).password(true).hint_text(hint).desired_width(width));
    };
    if d.service.server().is_some() {
        return secret(ui, &mut d.key, t("Clé de stream", "Stream key"), 500.0);
    }
    ui.horizontal(|ui| {
        let hint = match d.service {
            Service::Srt if d.listens => ":9000",
            Service::Srt => "192.168.1.20:9000",
            _ => "rtmp://serveur/application",
        };
        ui.add(egui::TextEdit::singleline(&mut d.server).hint_text(hint).desired_width(240.0));
        let hint = match d.service {
            Service::Srt => t("Identifiant de flux (facultatif)", "Stream ID (optional)"),
            _ => t("Clé de stream", "Stream key"),
        };
        secret(ui, &mut d.key, hint, 236.0);
    });
    if d.service == Service::Srt {
        ui.horizontal(|ui| {
            secret(ui, &mut d.passphrase, t("Mot de passe (facultatif)", "Passphrase (optional)"), 190.0);
            ui.add(egui::DragValue::new(&mut d.latency).range(20..=8000).suffix(" ms")).on_hover_text(t(
                "Réserve pour rattraper les pertes du réseau. Sur Internet, compte quatre fois le ping.",
                "Margin to recover network losses. Over the Internet, use four times the ping.",
            ));
            ui.checkbox(&mut d.listens, t("Attendre l'appel", "Wait for the call")).on_hover_text(t(
                "L'autre côté se connecte à nous, au lieu de l'inverse.",
                "The other side connects to us, instead of the opposite.",
            ));
        });
    }
}

fn state(ui: &mut egui::Ui, d: &Destination, snap: &Snapshot) {
    let program = snap.streams.iter().find(|s| s.route == Route::Program(d.program));
    if let Some(e) = program.and_then(|s| s.error.as_ref()) {
        ui.colored_label(theme::WARN, format!("{} : {e}", t("Encodeur en panne", "Encoder failure")));
        return;
    }
    let connecting = t("Connexion…", "Connecting…");
    let (Some(l), Some(s)) = (link(snap, d.id), program) else {
        ui.colored_label(theme::MUTED, connecting);
        return;
    };
    match &l.state {
        LinkState::Connecting if d.listens && d.service == Service::Srt => {
            ui.colored_label(theme::MUTED, t("En attente d'un appel…", "Waiting for a call…"));
        }
        LinkState::Connecting => _ = ui.colored_label(theme::MUTED, connecting),
        LinkState::Live(t) => {
            let rate = l.kilobits as f32 / 1000.0;
            ui.label(format!("{} · {rate:.1} Mbit/s · {}", clock(*t as f64), s.encoder));
        }
        LinkState::Retrying(e, n) => {
            let text = t("Reconnexion", "Reconnecting");
            ui.colored_label(theme::WARN, format!("{text} ({n}) : {e}"));
            // Jamais en ligne : c'est presque toujours la clé ou l'adresse.
            if l.drops == 0 && *n > 1 {
                ui.colored_label(
                    theme::MUTED,
                    t(
                        "Vérifie la clé, et que le direct est bien créé sur la plateforme.",
                        "Check the key, and that the live event exists on the platform.",
                    ),
                );
            }
        }
    }
    let mut troubles = Vec::new();
    if l.drops > 0 {
        troubles.push(format!("{} {}", l.drops, t("coupure(s)", "drop(s)")));
    }
    if l.skipped > 0 {
        troubles.push(format!("{} {}", l.skipped, t("images sautées (réseau)", "skipped frames (network)")));
    }
    if s.lost > 0 {
        troubles.push(format!("{} {}", s.lost, t("images répétées (encodeur)", "repeated frames (encoder)")));
    }
    if !troubles.is_empty() {
        ui.colored_label(theme::WARN, troubles.join(" · "));
    }
}

fn options(ui: &mut egui::Ui, snap: &Snapshot, p: &mut Preferences) {
    let on = p.destinations.iter().any(|d| d.on);
    ui.add_enabled_ui(!on, |ui| {
        ui.horizontal(|ui| {
            ui.colored_label(theme::MUTED, t("Image", "Picture"));
            let label = |h: Option<u32>| match h {
                Some(h) if h < snap.format.height => format!("{h}p"),
                _ => format!("{}p", snap.format.height),
            };
            egui::ComboBox::from_id_salt("height").width(90.0).selected_text(label(p.height)).show_ui(
                ui,
                |ui| {
                    ui.selectable_value(&mut p.height, None, label(None));
                    for h in [1080, 720, 480].into_iter().filter(|h| *h < snap.format.height) {
                        ui.selectable_value(&mut p.height, Some(h), format!("{h}p"));
                    }
                },
            );
            let rate = egui::DragValue::new(&mut p.kilobits).range(500..=50_000).speed(50).suffix(" kbit/s");
            ui.add(rate).on_hover_text(t(
                "6000 convient à toutes les plateformes en 1080p. Ta connexion doit pouvoir envoyer une fois et demie ce débit, par destination.",
                "6000 suits every platform in 1080p. Your connection must upload one and a half times this rate, per destination.",
            ));
            let name = |m: Option<Maker>| m.map_or(t("Encodeur auto", "Auto encoder"), Maker::label);
            egui::ComboBox::from_id_salt("maker").width(130.0).selected_text(name(p.maker)).show_ui(ui, |ui| {
                for m in std::iter::once(None).chain(Maker::ALL.map(Some)) {
                    ui.selectable_value(&mut p.maker, m, name(m));
                }
            });
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn some(service: Service, server: &str, key: &str) -> Destination {
        Destination { id: 1, service, server: server.into(), key: key.into(), on: true, ..Default::default() }
    }

    #[test]
    fn addresses_are_checked_before_leaving() {
        assert!(some(Service::Twitch, "", " ").address().is_err());
        assert_eq!(some(Service::Twitch, "", "k").address().unwrap().url, "rtmps://live.twitch.tv:443/app");
        assert!(some(Service::Rtmp, "http://x/y", "k").address().is_err());
        assert!(some(Service::Rtmp, "rtmp://x/y", "").address().is_ok());
        for bad in ["", "192.168.1.20", "hote:", "hote:0", "hote:99999"] {
            assert!(some(Service::Srt, bad, "").address().is_err(), "{bad}");
        }
        assert_eq!(some(Service::Srt, ":9000", "").address().unwrap().url, "srt://0.0.0.0:9000");
        let mut d = some(Service::Srt, "srt://hote:9000", "flux");
        assert_eq!(d.address().unwrap().url, "srt://hote:9000");
        d.passphrase = "court".into();
        assert!(d.address().is_err());
    }

    #[test]
    fn each_program_is_encoded_once() {
        let mut p = Preferences::default();
        assert!(p.streams().is_empty());
        let twice = |id, program| Destination { id, program, ..some(Service::YouTube, "", "k") };
        p.destinations = vec![twice(1, 0), twice(2, 0), twice(3, 1)];
        let to: Vec<_> = p.streams().iter().map(|s| s.to.len()).collect();
        assert_eq!(to, [2, 1]);
        // Rien ne repart tout seul au lancement suivant.
        let saved = serde_json::to_string(&p).unwrap();
        assert!(serde_json::from_str::<Preferences>(&saved).unwrap().streams().is_empty());
    }
}
