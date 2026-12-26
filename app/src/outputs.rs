//! Sorties : chacune montre ce qu'on lui a donné, sur l'écran de son choix.
//! Leurs fenêtres se redessinent seules, même si l'interface est réduite.
use crate::i18n::t;
use crate::icons::{self, Icon};
use crate::session::Session;
use crate::theme;
use eframe::egui::{
    self, Color32, CursorIcon, Key, Pos2, Rect, RichText, ViewportBuilder, ViewportId, pos2, vec2,
};
use eframe::{egui_wgpu::RenderState, wgpu};
use rl_engine::{Command, Engine, MIXES, Route, Snapshot, Viewer};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Au-delà, plus aucune carte graphique ne suit.
const MAX: usize = 8;
const REFRESH: Duration = Duration::from_secs(1);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Place {
    /// Fenêtre ordinaire, à déplacer où l'on veut.
    Window,
    /// Plein écran, par numéro d'écran.
    Screen(usize),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Output {
    /// Suit la sortie toute sa vie, même si d'autres sont retirées.
    id: u32,
    pub route: Route,
    place: Place,
    pub on: bool,
}

#[cfg(test)]
impl Output {
    pub fn sample(route: Route) -> Self {
        Self { id: 3, route, place: Place::Screen(1), on: true }
    }
}

/// Fenêtres à redessiner à chaque image du moteur.
pub type Windows = Arc<Mutex<Vec<ViewportId>>>;

struct Screen {
    label: String,
    /// Celui où se trouve l'interface.
    ours: bool,
}

pub struct Outputs {
    pub open: bool,
    windows: Windows,
    viewer: Viewer,
    render_state: RenderState,
    live: HashMap<u32, Arc<Window>>,
    screens: Vec<Screen>,
    checked: Option<Instant>,
    /// Ce que le moteur sait déjà.
    sent: Vec<Route>,
}

impl Outputs {
    pub fn new(windows: Windows, viewer: Viewer, render_state: RenderState) -> Self {
        Self {
            open: false,
            windows,
            viewer,
            render_state,
            live: HashMap::new(),
            screens: Vec::new(),
            checked: None,
            sent: Vec::new(),
        }
    }

    fn find_screens(&mut self, frame: &eframe::Frame) {
        if self.checked.is_some_and(|t| t.elapsed() < REFRESH) {
            return;
        }
        self.checked = Some(Instant::now());
        let Some(window) = frame.winit_window() else { return };
        let ours = window.current_monitor();
        // Le même ordre que celui qu'attend `with_monitor`.
        let screens = window.available_monitors().enumerate().map(|(n, m)| {
            let size = m.size();
            let label = format!("{} {} · {}×{}", t("Écran", "Screen"), n + 1, size.width, size.height);
            Screen { label, ours: ours.as_ref() == Some(&m) }
        });
        self.screens = screens.collect();
    }

    /// Ouvre, met à jour et ferme les fenêtres des sorties.
    pub fn update(
        &mut self,
        ctx: &egui::Context,
        frame: &eframe::Frame,
        engine: &Engine,
        session: &mut Session,
    ) {
        self.find_screens(frame);
        let mut ids = Vec::new();
        for (n, o) in session.outputs.iter_mut().enumerate() {
            if let Some(w) = self.live.get(&o.id) {
                if w.closed.swap(false, Relaxed) {
                    o.on = false;
                }
                if w.leave.swap(false, Relaxed) {
                    o.place = Place::Window;
                }
            }
            // Écran débranché : la sortie attend qu'il revienne.
            let lost = matches!(o.place, Place::Screen(s) if s >= self.screens.len());
            if !o.on || lost {
                self.live.remove(&o.id);
                continue;
            }
            let window = self.live.entry(o.id).or_insert_with(|| {
                Arc::new(Window {
                    route: Mutex::new(o.route),
                    texture: Mutex::new(None),
                    viewer: self.viewer.clone(),
                    render_state: self.render_state.clone(),
                    closed: AtomicBool::new(false),
                    leave: AtomicBool::new(false),
                })
            });
            *window.route.lock().unwrap() = o.route;
            let title = format!("Real-Live · {} {}", t("Sortie", "Output"), n + 1);
            let mut builder = ViewportBuilder::default()
                .with_title(title)
                .with_app_id(crate::APP_ID)
                .with_inner_size([960.0, 540.0])
                .with_min_inner_size([160.0, 90.0])
                // Le clavier reste à l'interface.
                .with_active(false);
            let full = matches!(o.place, Place::Screen(_));
            if let Place::Screen(s) = o.place {
                builder = builder.with_monitor(s).with_decorations(false).with_taskbar(false);
            }
            // La place fait partie de l'identité : changer d'écran rouvre une
            // fenêtre neuve, plus sûr que de déplacer un plein écran.
            let id = ViewportId::from_hash_of(("output", o.id, o.place));
            ids.push(id);
            let window = window.clone();
            ctx.show_viewport_deferred(id, builder, move |ui, _| window.show(ui, full));
        }
        self.live.retain(|id, _| session.outputs.iter().any(|o| o.id == *id));
        let mut windows = self.windows.lock().unwrap();
        if *windows != ids {
            *windows = ids;
        }
        drop(windows);
        let routes: Vec<_> = session.outputs.iter().filter(|o| o.on).map(|o| o.route).collect();
        if routes != self.sent {
            engine.send(Command::SetRoutes(routes.clone()));
            self.sent = routes;
        }
    }

    pub fn button(&mut self, ui: &mut egui::Ui, session: &Session) {
        let on = session.outputs.iter().filter(|o| o.on).count();
        let mut button = match on {
            0 => egui::Button::selectable(self.open, t("Sorties", "Outputs")),
            n => egui::Button::new(format!("{} · {n}", t("Sorties", "Outputs"))),
        };
        if on > 0 {
            button = button.fill(theme::LIVE);
        }
        if ui.add(button).clicked() {
            self.open = !self.open;
        }
    }

    pub fn panel(&mut self, ctx: &egui::Context, session: &mut Session) {
        let mut open = self.open;
        egui::Window::new(t("Sorties", "Outputs"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_pos([420.0, 60.0])
            .show(ctx, |ui| {
                ui.set_width(560.0);
                self.rows(ui, session);
            });
        self.open = open;
    }

    fn rows(&self, ui: &mut egui::Ui, session: &mut Session) {
        if session.outputs.is_empty() {
            let hint = t(
                "Une sortie envoie un programme, un aperçu ou une entrée fixe vers un écran ou un projecteur.",
                "An output sends a program, a preview or a fixed input to a screen or projector.",
            );
            ui.colored_label(theme::MUTED, hint);
        }
        let mut outputs = session.outputs.clone();
        let mut removed = None;
        for (n, o) in outputs.iter_mut().enumerate() {
            ui.push_id(o.id, |ui| {
                ui.horizontal(|ui| {
                    let name = RichText::new(format!("{} {}", t("Sortie", "Output"), n + 1)).strong();
                    let fill = if o.on { theme::LIVE } else { theme::CARD };
                    let button = egui::Button::new(name).fill(fill).min_size(vec2(84.0, 28.0));
                    let hint = if o.on { t("Éteindre", "Turn off") } else { t("Allumer", "Turn on") };
                    if ui.add(button).on_hover_text(hint).clicked() {
                        o.on = !o.on;
                    }
                    egui::ComboBox::from_id_salt("route")
                        .height(420.0)
                        .width(190.0)
                        .truncate()
                        .selected_text(route_name(session, o.route))
                        .show_ui(ui, |ui| {
                            for r in routes(session) {
                                ui.selectable_value(&mut o.route, r, route_name(session, r));
                            }
                        });
                    ui.colored_label(theme::MUTED, t("vers", "to"));
                    egui::ComboBox::from_id_salt("place")
                        .width(190.0)
                        .truncate()
                        .selected_text(self.place_name(o.place))
                        .show_ui(ui, |ui| {
                            for p in std::iter::once(Place::Window)
                                .chain((0..self.screens.len()).map(Place::Screen))
                            {
                                ui.selectable_value(&mut o.place, p, self.place_name(p));
                            }
                        });
                    // Une sortie allumée ne se retire pas par mégarde.
                    let remove = ui.add_enabled_ui(!o.on, |ui| {
                        icons::button(ui, Icon::Cross, theme::MUTED, t("Retirer", "Remove")).clicked()
                    });
                    if remove.inner {
                        removed = Some(n);
                    }
                });
                match o.place {
                    Place::Screen(s) if s >= self.screens.len() => {
                        let text = t(
                            "Écran débranché : la sortie attend son retour.",
                            "Screen unplugged: waiting for it.",
                        );
                        ui.colored_label(theme::WARN, text);
                    }
                    Place::Screen(s) if self.screens[s].ours => {
                        let text = t(
                            "C'est l'écran de l'interface : elle sera recouverte. Échap pour revenir.",
                            "This is the interface's screen: it will be covered. Escape to come back.",
                        );
                        ui.colored_label(theme::WARN, text);
                    }
                    _ => {}
                }
            });
        }
        if let Some(n) = removed {
            outputs.remove(n);
        }
        session.outputs = outputs;
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            let button = egui::Button::new(t("+ Ajouter une sortie", "+ Add output"));
            if ui.add_enabled(session.outputs.len() < MAX, button).clicked() {
                self.add(session);
            }
            ui.colored_label(
                theme::MUTED,
                t("Le changement de source est immédiat.", "Source changes are immediate."),
            );
        });
    }

    /// Nouvelle sortie, éteinte, sur le premier écran libre.
    fn add(&self, session: &mut Session) {
        let used = |s: usize| session.outputs.iter().any(|o| o.place == Place::Screen(s));
        let free = (0..self.screens.len()).find(|s| !self.screens[*s].ours && !used(*s));
        let id = session.outputs.iter().map(|o| o.id + 1).max().unwrap_or(1);
        session.outputs.push(Output {
            id,
            route: Route::Program(0),
            place: free.map_or(Place::Window, Place::Screen),
            on: false,
        });
    }

    fn place_name(&self, place: Place) -> String {
        match place {
            Place::Window => t("Fenêtre", "Window").into(),
            Place::Screen(s) => match self.screens.get(s) {
                Some(screen) => screen.label.clone(),
                None => format!("{} {}", t("Écran", "Screen"), s + 1),
            },
        }
    }
}

fn routes(session: &Session) -> Vec<Route> {
    let mixes = (0..MIXES).map(Route::Program).chain((0..MIXES).map(Route::Preview));
    mixes.chain(session.items.iter().map(|i| Route::Input(i.id))).chain([Route::Black]).collect()
}

fn route_name(session: &Session, route: Route) -> String {
    match route {
        Route::Program(n) => format!("{} {}", t("Programme", "Program"), n + 1),
        Route::Preview(n) => format!("{} {}", t("Aperçu", "Preview"), n + 1),
        Route::Input(id) => {
            let number = session.items.iter().position(|i| i.id == id).map_or(0, |n| n + 1);
            format!("{}  {}", number, session.name(Some(id)))
        }
        Route::Black => t("Noir", "Black").into(),
    }
}

/// Une fenêtre de sortie, dessinée sans passer par l'interface.
struct Window {
    route: Mutex<Route>,
    /// Image du moteur et son numéro chez egui.
    texture: Mutex<Option<(wgpu::TextureView, egui::TextureId)>>,
    viewer: Viewer,
    render_state: RenderState,
    closed: AtomicBool,
    /// Quitter le plein écran.
    leave: AtomicBool,
}

impl Window {
    fn show(&self, ui: &mut egui::Ui, full: bool) {
        let snap = self.viewer.snapshot();
        let route = *self.route.lock().unwrap();
        egui::CentralPanel::default().frame(egui::Frame::new().fill(Color32::BLACK)).show(ui, |ui| {
            if let Some(target) = snap.route(route) {
                let uv = Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0));
                let rect = fit(ui.max_rect(), &snap);
                ui.painter().image(self.texture(&target.view), rect, uv, Color32::WHITE);
            }
        });
        let ctx = ui.ctx();
        if full {
            ctx.set_cursor_icon(CursorIcon::None);
        }
        let (close, escape) = ctx.input(|i| (i.viewport().close_requested(), i.key_pressed(Key::Escape)));
        if close {
            self.closed.store(true, Relaxed);
        }
        if full && escape {
            self.leave.store(true, Relaxed);
        }
    }

    fn texture(&self, view: &wgpu::TextureView) -> egui::TextureId {
        let mut known = self.texture.lock().unwrap();
        if let Some((v, id)) = known.as_ref()
            && v == view
        {
            return *id;
        }
        let rs = &self.render_state;
        let mut renderer = rs.renderer.write();
        if let Some((_, old)) = known.take() {
            renderer.free_texture(&old);
        }
        let id = renderer.register_native_texture(&rs.device, view, wgpu::FilterMode::Linear);
        *known = Some((view.clone(), id));
        id
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        if let Some((_, id)) = self.texture.lock().unwrap().take() {
            self.render_state.renderer.write().free_texture(&id);
        }
    }
}

/// Image entière, centrée, sans la déformer.
fn fit(area: Rect, snap: &Snapshot) -> Rect {
    let aspect = snap.format.aspect();
    let size = vec2(area.width().min(area.height() * aspect), area.height().min(area.width() / aspect));
    Rect::from_center_size(area.center(), size)
}
