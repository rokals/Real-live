//! Inspecteur : tout ce que l'on peut savoir et régler sur une entrée, en
//! sections repliables. À droite, ou dans sa propre fenêtre.
use crate::details::{self, Context};
use crate::files::Files;
use crate::i18n::t;
use crate::icons::{self, Icon};
use crate::session::Session;
use crate::textures::Textures;
use crate::theme;
use crate::timer;
use eframe::egui::{
    self, Align2, CursorIcon, FontId, Pos2, Rect, RichText, Sense, Shape, Stroke, StrokeKind, Vec2, pos2,
    vec2,
};
use rl_engine::{
    Adjust, Command, Engine, InputConfig, InputId, Key, KeyMode, Layer, ListStatus, MediaKind, Mix,
    Placement, Playback, Playlist, Snapshot, SourceSpec, Strip,
};

/// Section du panneau.
#[derive(Clone, Copy, Default, PartialEq)]
enum Tab {
    Info,
    Playback,
    List,
    Sound,
    #[default]
    Picture,
    Layers,
    Key,
    Color,
    Time,
    Look,
}

/// Sections ouvertes la première fois.
const OPEN: [bool; 10] = [true, true, true, true, false, false, false, false, true, true];

pub struct Inspector {
    open: bool,
    selected: Option<InputId>,
    /// Section en cours : c'est elle que servent les poignées de l'aperçu.
    tab: Tab,
    sections: [bool; 10],
    /// Calque choisi dans la liste.
    layer: usize,
    grab: Option<Grab>,
    /// Entrée montrée brute, le temps de choisir la couleur de son fond.
    pipette: Option<InputId>,
    /// Faux le temps du clic qui vient de l'activer.
    armed: bool,
    cancel: bool,
}

impl Default for Inspector {
    fn default() -> Self {
        Self {
            open: false,
            selected: None,
            tab: Tab::default(),
            sections: OPEN,
            layer: 0,
            grab: None,
            pipette: None,
            armed: false,
            cancel: false,
        }
    }
}

/// Geste en cours dans l'aperçu.
#[derive(Clone, Copy)]
struct Grab {
    start: Placement,
    origin: Pos2,
    resize: bool,
}

/// Ce que le panneau demande au reste de l'interface.
#[derive(Clone, Copy, PartialEq)]
pub enum Ask {
    /// Changer le fichier ou l'appareil de cette entrée.
    Replace(InputId),
}

impl Inspector {
    pub fn is_open(&self) -> bool {
        self.open
    }

    /// Une entrée est en cours de réglage.
    pub fn is_busy(&self) -> bool {
        self.open && self.selected.is_some()
    }

    pub fn toggle(&mut self, id: Option<InputId>) {
        self.open = !self.open;
        if let (true, Some(id)) = (self.open, id) {
            self.open(id);
        }
    }

    pub fn open(&mut self, id: InputId) {
        self.open = true;
        if self.selected != Some(id) {
            (self.selected, self.layer, self.grab) = (Some(id), 0, None);
        }
    }

    /// Suit l'entrée cliquée si le panneau est déjà ouvert.
    pub fn follow(&mut self, id: InputId) {
        if self.open {
            self.open(id);
        }
    }

    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        engine: &Engine,
        session: &mut Session,
        c: &mut Context,
    ) -> Option<Ask> {
        let snap = c.snap;
        let mut ask = None;
        let index = session.items.iter().position(|i| Some(i.id) == self.selected);
        ui.horizontal(|ui| {
            let width = ui.available_width() - 60.0;
            match index {
                Some(n) => {
                    let edit = egui::TextEdit::singleline(&mut session.items[n].name).desired_width(width);
                    ui.add(edit).on_hover_text(t("Nom de l'entrée", "Input name"));
                }
                None => {
                    let title = RichText::new(t("Inspecteur", "Inspector")).strong();
                    ui.add_sized(vec2(width, 20.0), egui::Label::new(title));
                }
            }
            let hint = if c.settings.inspector_apart {
                t("Ranger à droite", "Dock to the right")
            } else {
                t("Dans sa propre fenêtre", "In its own window")
            };
            if icons::button(ui, Icon::Detach, theme::MUTED, hint).clicked() {
                c.settings.inspector_apart = !c.settings.inspector_apart;
            }
            if icons::button(ui, Icon::Cross, theme::MUTED, t("Fermer", "Close")).clicked() {
                self.open = false;
            }
        });
        let info = index.and_then(|n| snap.inputs.iter().find(|i| i.id == session.items[n].id));
        let (Some(index), Some(info)) = (index, info) else {
            if index.is_none() {
                self.selected = None;
                ui.add_space(12.0);
                ui.colored_label(
                    theme::MUTED,
                    t("Clique une entrée pour voir ses réglages.", "Click an input to see its settings."),
                );
            }
            return None;
        };
        let id = session.items[index].id;
        let spec = session.items[index].spec.clone();
        let mut config = session.items[index].config.clone();
        let kind = info.media.as_ref().and_then(|m| m.info.as_ref()).map(|i| i.kind);
        let timed = matches!(kind, Some(MediaKind::Video | MediaKind::Audio));
        let picture = info.picture;
        if snap.mixes[session.active].preview != Some(id) && picture {
            let r = ui.button(t("Montrer dans l'aperçu", "Show in preview"));
            if r.clicked() {
                session.mix(engine, Mix::Preview(Some(id)));
            }
        }
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            ui.push_id(id, |ui| {
                // Place de la barre de défilement.
                ui.set_width(ui.available_width() - 6.0);
                if let SourceSpec::Timer(_) = &spec {
                    self.section(ui, Tab::Time, t("Temps", "Time"), false, |_, ui| {
                        timer::time_section(ui, engine, session, id, info.timer.as_ref());
                    });
                    self.section(ui, Tab::Look, t("Apparence", "Look"), false, |_, ui| {
                        timer::look_section(ui, engine, session, id);
                    });
                } else {
                    self.section(ui, Tab::Info, t("Infos", "Info"), false, |_, ui| {
                        if details::info(ui, engine, session, info) {
                            ask = Some(Ask::Replace(id));
                        }
                    });
                }
                if let SourceSpec::List(list) = &spec {
                    self.section(ui, Tab::List, t("Liste", "List"), false, |_, ui| {
                        if let Some(new) = list_editor(ui, engine, id, list, info.list, c.files) {
                            session.edit_list(engine, id, new);
                        }
                    });
                }
                if timed || info.live.is_some() && picture {
                    let changed = config.playback != Playback::default();
                    let title = if timed { t("Lecture", "Playback") } else { t("Retard", "Delay") };
                    self.section(ui, Tab::Playback, title, changed, |_, ui| {
                        details::playback(ui, engine, info, &mut config.playback);
                    });
                }
                if info.level.is_some() {
                    let changed = config.sound != Strip::default();
                    self.section(ui, Tab::Sound, t("Son", "Sound"), changed, |_, ui| {
                        let mut solo = session.solo.contains(&id);
                        let before = solo;
                        let path = match &spec {
                            SourceSpec::File(p) => Some(p.as_path()),
                            _ => None,
                        };
                        let all = details::sound(
                            ui,
                            info,
                            path,
                            &mut config,
                            &mut solo,
                            snap.mixes[1].enabled,
                            c.levels,
                            &mut c.settings.loudness,
                        );
                        if all {
                            c.levels.level_all(session, c.settings.loudness);
                        }
                        if solo != before {
                            session.toggle_solo(engine, id);
                        }
                    });
                }
                if picture {
                    if spec != SourceSpec::Scene {
                        let changed = config.placement != Placement::default();
                        self.section(ui, Tab::Picture, t("Position", "Position"), changed, |_, ui| {
                            placement_editor(ui, &mut config.placement);
                        });
                    }
                    let changed = !config.layers.is_empty();
                    self.section(ui, Tab::Layers, t("Calques", "Layers"), changed, |me, ui| {
                        me.layers(ui, session, id, &mut config);
                    });
                    let changed = config.key.mode != KeyMode::Off;
                    self.section(ui, Tab::Key, t("Fond vert", "Key"), changed, |me, ui| {
                        me.key_editor(ui, engine, session, snap, id, &mut config.key);
                    });
                    let changed = config.adjust != Adjust::default();
                    self.section(ui, Tab::Color, t("Couleurs", "Colors"), changed, |_, ui| {
                        adjust_editor(ui, &mut config.adjust);
                    });
                }
            });
        });
        session.configure(engine, id, config);
        ask
    }

    /// Le même panneau dans sa propre fenêtre, à poser sur un autre écran.
    pub fn window(
        &mut self,
        ctx: &egui::Context,
        engine: &Engine,
        session: &mut Session,
        c: &mut Context,
    ) -> Option<Ask> {
        let builder = egui::ViewportBuilder::default()
            .with_title(t("Real-Live · Inspecteur", "Real-Live · Inspector"))
            .with_app_id(crate::APP_ID)
            .with_inner_size([380.0, 720.0])
            .with_min_inner_size([350.0, 300.0]);
        ctx.show_viewport_immediate(egui::ViewportId::from_hash_of("inspector"), builder, |ui, _| {
            let frame = egui::Frame::new().fill(theme::PANEL).inner_margin(10.0);
            let ask =
                egui::CentralPanel::default().frame(frame).show(ui, |ui| self.show(ui, engine, session, c));
            if ui.ctx().input(|i| i.viewport().close_requested()) {
                // La fermer range le panneau, sans le perdre.
                c.settings.inspector_apart = false;
            }
            ask.inner
        })
    }

    /// Section repliable. Le point bleu signale des réglages modifiés.
    fn section(
        &mut self,
        ui: &mut egui::Ui,
        tab: Tab,
        title: &str,
        changed: bool,
        add: impl FnOnce(&mut Self, &mut egui::Ui),
    ) {
        let open = self.sections[tab as usize];
        let (bar, r) = ui.allocate_exact_size(vec2(ui.available_width(), 26.0), Sense::click());
        r.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, open, title));
        let p = ui.painter();
        p.rect_filled(bar, 4, if r.hovered() { theme::CARD_HOVER } else { theme::CARD });
        let at = bar.left_center() + vec2(13.0, 0.0);
        let arrow = if open {
            vec![at + vec2(-4.5, -2.5), at + vec2(4.5, -2.5), at + vec2(0.0, 3.5)]
        } else {
            vec![at + vec2(-2.5, -4.5), at + vec2(3.5, 0.0), at + vec2(-2.5, 4.5)]
        };
        p.add(Shape::convex_polygon(arrow, theme::MUTED, Stroke::NONE));
        let font = FontId::proportional(13.5);
        p.text(bar.left_center() + vec2(26.0, 0.0), Align2::LEFT_CENTER, title, font, theme::TEXT);
        if changed {
            p.circle_filled(bar.right_center() - vec2(12.0, 0.0), 3.0, theme::ACCENT);
        }
        if r.clicked() {
            self.sections[tab as usize] = !open;
            if !open {
                self.tab = tab;
            }
        }
        if !open {
            return;
        }
        let body = egui::Frame::new().inner_margin(egui::Margin { left: 6, right: 2, top: 4, bottom: 8 });
        let area = body.show(ui, |ui| ui.push_id(tab as usize, |ui| add(self, ui))).response.rect;
        // Travailler dans une section en fait la section en cours.
        if ui.input(|i| i.pointer.any_pressed()) && ui.rect_contains_pointer(area) {
            self.tab = tab;
        }
    }

    fn key_editor(
        &mut self,
        ui: &mut egui::Ui,
        engine: &Engine,
        session: &Session,
        snap: &Snapshot,
        id: InputId,
        key: &mut Key,
    ) {
        ui.horizontal(|ui| {
            for (mode, label) in [
                (KeyMode::Off, t("Non", "Off")),
                (KeyMode::Chroma, t("Couleur", "Color")),
                (KeyMode::Luma, t("Noir", "Black")),
            ] {
                ui.selectable_value(&mut key.mode, mode, label);
            }
        });
        let hint = match key.mode {
            KeyMode::Off => {
                t("Rend une partie de l'image transparente.", "Makes part of the picture transparent.")
            }
            KeyMode::Chroma => t("Retire un fond vert ou bleu.", "Removes a green or blue background."),
            KeyMode::Luma => t(
                "Retire les parties sombres, pour un logo sur noir.",
                "Removes dark parts, for a logo on black.",
            ),
        };
        ui.colored_label(theme::MUTED, hint);
        if key.mode == KeyMode::Off {
            return;
        }
        ui.add_space(4.0);
        if key.mode == KeyMode::Chroma {
            ui.horizontal(|ui| {
                ui.color_edit_button_srgb(&mut key.color);
                for (label, color) in [(t("Vert", "Green"), [0, 177, 64]), (t("Bleu", "Blue"), [0, 71, 187])]
                {
                    if ui.button(label).clicked() {
                        key.color = color;
                    }
                }
                let on_air = snap.inputs.iter().any(|i| i.id == id && i.on_air);
                let active = self.pipette.is_some();
                let button = egui::Button::selectable(active, t("Pipette", "Pick"));
                let r = ui
                    .add_enabled(!on_air, button)
                    .on_hover_text(t(
                        "Clique ensuite sur le fond dans l'aperçu",
                        "Then click the background in the preview",
                    ))
                    .on_disabled_hover_text(t(
                        "Pas à l'antenne : l'image y passerait brute un instant",
                        "Not while on air: the raw picture would show for a moment",
                    ));
                if r.clicked() {
                    self.armed = false;
                    if active {
                        self.cancel = true;
                    } else {
                        // Image brute, sans calques, pour viser juste.
                        self.pipette = Some(id);
                        session.mix(engine, Mix::Preview(Some(id)));
                        // L'image brute, mais toujours le même son.
                        let sound = session.items.iter().find(|i| i.id == id).map(|i| i.config.sound);
                        let raw = InputConfig { sound: sound.unwrap_or_default(), ..Default::default() };
                        engine.send(Command::Configure(id, Box::new(raw)));
                    }
                }
            });
            ui.add_space(4.0);
        }
        percent(ui, t("Seuil", "Threshold"), &mut key.tolerance, 0.0..=0.6);
        percent(ui, t("Douceur", "Softness"), &mut key.softness, 0.0..=0.5);
        if key.mode == KeyMode::Chroma {
            percent(ui, t("Reflets", "Spill"), &mut key.spill, 0.0..=1.0);
        }
        ui.add_space(6.0);
        if ui.button(t("Réglages d'usine", "Defaults")).clicked() {
            *key = Key { mode: key.mode, color: key.color, ..Default::default() };
        }
    }

    /// Clic dans l'aperçu pendant que la pipette est active. Vrai si elle l'est.
    fn pick(
        &mut self,
        ui: &egui::Ui,
        screen: Rect,
        engine: &Engine,
        session: &mut Session,
        snap: &Snapshot,
        textures: &Textures,
    ) -> bool {
        let Some(id) = self.pipette else { return false };
        let on_air = snap.inputs.iter().any(|i| i.id == id && i.on_air);
        let armed = std::mem::replace(&mut self.armed, true);
        let elsewhere = ui.input(|i| {
            i.key_pressed(egui::Key::Escape)
                || i.pointer.any_pressed() && i.pointer.interact_pos().is_some_and(|p| !screen.contains(p))
        }) && armed;
        // Quitter l'onglet, l'entrée ou passer à l'antenne annule l'essai.
        let cancel = std::mem::take(&mut self.cancel);
        if !self.open || self.selected != Some(id) || self.tab != Tab::Key || on_air || elsewhere || cancel {
            self.pipette = None;
            session.restore(engine, id);
            return true;
        }
        let r = ui.interact(screen, ui.scope_id().with("pipette"), Sense::click());
        if r.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::Crosshair);
        }
        if let Some(p) = r.interact_pointer_pos().filter(|_| r.clicked()) {
            let color =
                textures.sample(&snap.mixes[session.active].preview_target, (p - screen.min) / screen.size());
            if let Some(item) = session.items.iter_mut().find(|i| i.id == id) {
                item.config.key.color = color;
            }
            self.pipette = None;
            session.restore(engine, id);
        }
        true
    }

    fn layers(&mut self, ui: &mut egui::Ui, session: &Session, id: InputId, config: &mut InputConfig) {
        let others = || session.items.iter().filter(|i| i.id != id);
        ui.menu_button(t("+ Ajouter un calque", "+ Add a layer"), |ui| {
            let mut any = false;
            for item in others() {
                any = true;
                if ui.button(&item.name).clicked() {
                    config.layers.push(Layer {
                        source: item.id,
                        placement: Placement::at(0.8, 0.78, 0.35),
                        visible: true,
                    });
                    self.layer = config.layers.len() - 1;
                }
            }
            if !any {
                ui.label(t("Ajoute d'abord une autre entrée", "Add another input first"));
            }
        });
        if config.layers.is_empty() {
            ui.colored_label(
                theme::MUTED,
                t(
                    "Pose d'autres entrées par-dessus celle-ci : PiP, logo, écran partagé…",
                    "Place other inputs on top of this one: PiP, logo, split screen…",
                ),
            );
            return;
        }
        self.layer = self.layer.min(config.layers.len() - 1);
        let mut action = None;
        // Le calque de devant en haut de la liste, comme on le voit.
        for n in (0..config.layers.len()).rev() {
            let layer = &mut config.layers[n];
            let name = session.name(Some(layer.source));
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                let color = if layer.visible { theme::TEXT } else { theme::MUTED };
                let icon = if layer.visible { Icon::Shown } else { Icon::Hidden };
                if icons::button(ui, icon, color, t("Afficher ou masquer", "Show or hide")).clicked() {
                    layer.visible = !layer.visible;
                }
                let row =
                    egui::Button::selectable(self.layer == n, RichText::new(name).color(color)).truncate();
                let width = ui.available_width() - 70.0;
                if ui.add_sized(vec2(width, 22.0), row).clicked() {
                    self.layer = n;
                }
                if icons::button(ui, Icon::Up, theme::MUTED, t("Vers l'avant", "Bring forward")).clicked() {
                    action = Some((n, n + 1));
                }
                if icons::button(ui, Icon::Down, theme::MUTED, t("Vers le fond", "Send back")).clicked() {
                    action = n.checked_sub(1).map(|m| (n, m));
                }
                if icons::button(ui, Icon::Cross, theme::MUTED, t("Retirer", "Remove")).clicked() {
                    action = Some((n, usize::MAX));
                }
            });
        }
        match action {
            Some((n, usize::MAX)) => {
                config.layers.remove(n);
            }
            Some((n, m)) if m < config.layers.len() => {
                config.layers.swap(n, m);
                self.layer = m;
            }
            _ => {}
        }
        if let Some(layer) = config.layers.get_mut(self.layer) {
            ui.separator();
            ui.push_id(self.layer, |ui| placement_editor(ui, &mut layer.placement));
        }
    }

    /// Poignées dans l'aperçu : glisser pour déplacer, un coin ou la molette
    /// pour la taille.
    pub fn handles(
        &mut self,
        ui: &mut egui::Ui,
        screen: Rect,
        engine: &Engine,
        session: &mut Session,
        snap: &Snapshot,
        textures: &Textures,
    ) {
        if self.pick(ui, screen, engine, session, snap, textures) {
            return;
        }
        let Some(id) =
            self.selected.filter(|id| self.open && snap.mixes[session.active].preview == Some(*id))
        else {
            return;
        };
        let Some(item) = session.items.iter().find(|i| i.id == id) else { return };
        let mut config = item.config.clone();
        let shown = |tab: Tab| self.sections[tab as usize];
        let source = match self.tab {
            // Une composition n'a pas d'image propre à déplacer.
            Tab::Picture if item.spec != SourceSpec::Scene && shown(Tab::Picture) => id,
            Tab::Layers if shown(Tab::Layers) => match config.layers.get(self.layer) {
                Some(l) => l.source,
                None => return,
            },
            _ => return,
        };
        let placement = match self.tab {
            Tab::Layers => &mut config.layers[self.layer].placement,
            _ => &mut config.placement,
        };
        let output = snap.format.aspect();
        let aspect = snap.inputs.iter().find(|i| i.id == source).and_then(|i| i.aspect).unwrap_or(output);
        let on_screen = |p: &Placement| {
            let (r, _) = p.resolve(aspect, output);
            Rect::from_min_size(screen.min + vec2(r.x, r.y) * screen.size(), vec2(r.w, r.h) * screen.size())
        };

        let r = ui.interact(screen, ui.scope_id().with("handles"), Sense::click_and_drag());
        let box_now = on_screen(placement);
        let corner = |p: Pos2| {
            [box_now.left_top(), box_now.right_top(), box_now.left_bottom(), box_now.right_bottom()]
                .iter()
                .any(|c| c.distance(p) < 12.0)
        };
        if let Some(p) = r.hover_pos() {
            if corner(p) {
                ui.ctx().set_cursor_icon(CursorIcon::ResizeNwSe);
            } else if box_now.contains(p) {
                ui.ctx().set_cursor_icon(CursorIcon::Grab);
            }
            let wheel = ui.input(|i| i.smooth_scroll_delta().y);
            if wheel != 0.0 {
                placement.scale = (placement.scale * (wheel / 400.0).exp()).clamp(0.02, 10.0);
            }
        }
        if r.drag_started()
            && let Some(origin) = ui.input(|i| i.pointer.press_origin())
        {
            self.grab = (corner(origin) || box_now.contains(origin)).then_some(Grab {
                start: *placement,
                origin,
                resize: corner(origin),
            });
        }
        if let (Some(g), Some(p)) = (self.grab, r.interact_pointer_pos()) {
            if g.resize {
                // Autour du centre : le rapport des distances donne l'échelle.
                let center = screen.min + vec2(g.start.x, g.start.y) * screen.size();
                let ratio = (p - center).length() / (g.origin - center).length().max(1.0);
                placement.scale = (g.start.scale * ratio).clamp(0.02, 10.0);
            } else {
                let d: Vec2 = (p - g.origin) / screen.size();
                // Le centre de l'image s'aimante au centre de l'écran.
                let snap_to = |v: f32| if (v - 0.5).abs() < 0.012 { 0.5 } else { v };
                placement.x = snap_to(g.start.x + d.x);
                placement.y = snap_to(g.start.y + d.y);
            }
        }
        if !r.dragged() {
            self.grab = None;
        }

        let area = on_screen(placement);
        let p = ui.painter().with_clip_rect(screen.expand(2.0));
        p.rect_stroke(area, 0, Stroke::new(1.5, theme::ACCENT), StrokeKind::Middle);
        for c in [area.left_top(), area.right_top(), area.left_bottom(), area.right_bottom()] {
            p.rect_filled(Rect::from_center_size(c, Vec2::splat(9.0)), 2, theme::ACCENT);
        }
        if self.grab.is_some_and(|g| !g.resize) {
            let guide = Stroke::new(1.0, theme::ACCENT.gamma_multiply(0.6));
            if placement.x == 0.5 {
                p.vline(screen.center().x, screen.y_range(), guide);
            }
            if placement.y == 0.5 {
                p.hline(screen.x_range(), screen.center().y, guide);
            }
        }
        session.configure(engine, id, config);
    }
}

pub fn placement_editor(ui: &mut egui::Ui, p: &mut Placement) {
    ui.colored_label(theme::MUTED, t("Positions toutes faites", "Ready-made positions"));
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(4.0, 4.0);
        for (label, x, y, scale) in [
            (t("Plein écran", "Full screen"), 0.5, 0.5, 1.0),
            (t("Moitié gauche", "Left half"), 0.25, 0.5, 0.5),
            (t("Moitié droite", "Right half"), 0.75, 0.5, 0.5),
            (t("Haut gauche", "Top left"), 0.2, 0.22, 0.35),
            (t("Haut droite", "Top right"), 0.8, 0.22, 0.35),
            (t("Bas gauche", "Bottom left"), 0.2, 0.78, 0.35),
            (t("Bas droite", "Bottom right"), 0.8, 0.78, 0.35),
        ] {
            if preset(ui, label, pos2(x, y), scale) {
                (p.x, p.y, p.scale) = (x, y, scale);
            }
        }
    });
    ui.add_space(4.0);
    percent(ui, t("Taille", "Size"), &mut p.scale, 0.02..=4.0);
    percent(ui, t("Horizontal", "Horizontal"), &mut p.x, -1.0..=2.0);
    percent(ui, t("Vertical", "Vertical"), &mut p.y, -1.0..=2.0);
    percent(ui, t("Opacité", "Opacity"), &mut p.opacity, 0.0..=1.0);
    ui.add_space(6.0);
    ui.colored_label(theme::MUTED, t("Recadrage", "Crop"));
    let [left, top, right, bottom] = &mut p.crop;
    percent(ui, t("Gauche", "Left"), left, 0.0..=0.95);
    percent(ui, t("Droite", "Right"), right, 0.0..=0.95);
    percent(ui, t("Haut", "Top"), top, 0.0..=0.95);
    percent(ui, t("Bas", "Bottom"), bottom, 0.0..=0.95);
    ui.add_space(6.0);
    ui.colored_label(theme::MUTED, t("Cadre", "Frame"));
    percent(ui, t("Épaisseur", "Width"), &mut p.border, 0.0..=0.05);
    percent(ui, t("Arrondi", "Rounding"), &mut p.radius, 0.0..=0.5);
    ui.horizontal(|ui| {
        ui.label(t("Couleur", "Color"));
        ui.color_edit_button_srgb(&mut p.border_color);
    });
    ui.add_space(6.0);
    if ui.button(t("Tout remettre à zéro", "Reset all")).clicked() {
        *p = Placement::default();
    }
}

/// Curseur en pourcentage ; double-clic sur le nom pour revenir à la valeur d'usine.
pub fn percent(ui: &mut egui::Ui, label: &str, value: &mut f32, range: std::ops::RangeInclusive<f32>) {
    ui.horizontal(|ui| {
        let (rect, _) = ui.allocate_exact_size(vec2(78.0, 18.0), Sense::hover());
        let font = egui::TextStyle::Body.resolve(ui.style());
        ui.painter().text(rect.left_center(), egui::Align2::LEFT_CENTER, label, font, theme::TEXT);
        ui.spacing_mut().slider_width = (ui.available_width() - 84.0).max(60.0);
        ui.add(
            egui::Slider::new(value, range)
                .custom_formatter(|v, _| format!("{:.1} %", v * 100.0))
                .custom_parser(|s| {
                    s.trim_end_matches(['%', ' ']).replace(',', ".").parse().ok().map(|v: f64| v / 100.0)
                }),
        );
    });
}

/// Petit schéma cliquable de l'emplacement.
fn preset(ui: &mut egui::Ui, label: &str, center: Pos2, scale: f32) -> bool {
    let (rect, r) = ui.allocate_exact_size(vec2(36.0, 22.0), Sense::click());
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
    let p = ui.painter();
    p.rect_filled(rect, 3, if r.hovered() { theme::CARD_HOVER } else { theme::CARD });
    let screen = rect.shrink(3.0);
    let at = screen.min + center.to_vec2() * screen.size();
    let color = if r.hovered() { theme::ACCENT } else { theme::MUTED };
    p.rect_filled(Rect::from_center_size(at, screen.size() * scale).shrink(0.5), 1, color);
    r.on_hover_text(label).clicked()
}

fn adjust_editor(ui: &mut egui::Ui, a: &mut Adjust) {
    percent(ui, t("Lumière", "Brightness"), &mut a.brightness, -0.5..=0.5);
    percent(ui, t("Contraste", "Contrast"), &mut a.contrast, 0.0..=2.0);
    percent(ui, t("Saturation", "Saturation"), &mut a.saturation, 0.0..=2.0);
    percent(ui, "Gamma", &mut a.gamma, 0.3..=3.0);
    // La teinte est en degrés ; 100 % = un demi-tour.
    let mut hue = a.hue / 180.0;
    percent(ui, t("Teinte", "Hue"), &mut hue, -1.0..=1.0);
    // Sans vrai changement, ne pas réécrire : l'arrondi suffirait à tout renvoyer.
    if (hue * 180.0 - a.hue).abs() > 0.01 {
        a.hue = hue * 180.0;
    }
    ui.add_space(6.0);
    if ui.button(t("Tout remettre à zéro", "Reset all")).clicked() {
        *a = Adjust::default();
    }
}

/// Contenu d'une playlist. Rend la nouvelle liste si elle a changé.
fn list_editor(
    ui: &mut egui::Ui,
    engine: &Engine,
    id: InputId,
    list: &Playlist,
    status: Option<ListStatus>,
    files: &Files,
) -> Option<Playlist> {
    let mut new = list.clone();
    ui.horizontal(|ui| {
        if ui.button(t("+ Ajouter des fichiers…", "+ Add files…")).clicked() {
            files.list(ui.ctx(), Some(id));
        }
        if ui.button(t("Trier", "Sort")).on_hover_text(t("Par nom de fichier", "By file name")).clicked() {
            new.files.sort_by_key(|f| f.file_name().map(|n| n.to_string_lossy().to_lowercase()));
        }
    });
    ui.add_space(4.0);
    egui::Grid::new("list times").num_columns(2).show(ui, |ui| {
        ui.label(t("Durée d'une image", "Time per picture"));
        seconds(ui, &mut new.image_ms, 500..=3_600_000);
        ui.end_row();
        ui.label(t("Fondu entre deux", "Crossfade"));
        seconds(ui, &mut new.fade_ms, 0..=10_000);
        ui.end_row();
    });
    ui.separator();
    let last = new.files.len().saturating_sub(1);
    let mut moved = None;
    let mut removed = None;
    for (n, file) in list.files.iter().enumerate() {
        let name = file.file_name().unwrap_or(file.as_os_str()).to_string_lossy();
        ui.push_id(n, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                let on = status.is_some_and(|s| s.index == n);
                let text = RichText::new(format!("{}  {name}", n + 1));
                let row = egui::Button::selectable(on, text).truncate().right_text("");
                let width = ui.available_width() - 68.0;
                let r = ui.add_sized(vec2(width, 22.0), row);
                if r.on_hover_text(t("Passer à ce fichier", "Go to this file")).clicked() {
                    engine.send(Command::GoTo(id, n));
                }
                if icons::button(ui, Icon::Up, theme::MUTED, t("Plus tôt", "Earlier")).clicked() && n > 0 {
                    moved = Some((n, n - 1));
                }
                if icons::button(ui, Icon::Down, theme::MUTED, t("Plus tard", "Later")).clicked() && n < last
                {
                    moved = Some((n, n + 1));
                }
                if icons::button(ui, Icon::Cross, theme::MUTED, t("Retirer", "Remove")).clicked() {
                    removed = Some(n);
                }
            });
        });
    }
    if let Some((a, b)) = moved {
        new.files.swap(a, b);
    }
    if let Some(n) = removed {
        new.files.remove(n);
    }
    if let Some(s) = status.filter(|s| s.skipped > 0) {
        let text = t("Fichiers illisibles ou sans image, passés :", "Unreadable or audio files, skipped:");
        ui.colored_label(theme::WARN, format!("{text} {}", s.skipped));
    }
    (new != *list).then_some(new)
}

fn seconds(ui: &mut egui::Ui, ms: &mut u32, range: std::ops::RangeInclusive<u32>) {
    let mut value = *ms as f64 / 1000.0;
    let range = *range.start() as f64 / 1000.0..=*range.end() as f64 / 1000.0;
    if ui
        .add(egui::DragValue::new(&mut value).range(range).speed(0.05).max_decimals(1).suffix(" s"))
        .changed()
    {
        *ms = (value * 1000.0).round() as u32;
    }
}
