//! Réglages d'une entrée : position, calques. S'ouvre à droite à la demande.
use crate::i18n::t;
use crate::icons::{self, Icon};
use crate::session::Session;
use crate::theme;
use eframe::egui::{self, CursorIcon, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, Vec2, pos2, vec2};
use rl_engine::{Command, Engine, InputConfig, InputId, Layer, Placement, Snapshot};

#[derive(Clone, Copy, Default, PartialEq)]
enum Tab {
    #[default]
    Picture,
    Layers,
}

#[derive(Default)]
pub struct Inspector {
    selected: Option<InputId>,
    tab: Tab,
    /// Calque choisi dans la liste.
    layer: usize,
    grab: Option<Grab>,
}

/// Geste en cours dans l'aperçu.
#[derive(Clone, Copy)]
struct Grab {
    start: Placement,
    origin: Pos2,
    resize: bool,
}

impl Inspector {
    pub fn is_open(&self) -> bool {
        self.selected.is_some()
    }

    pub fn open(&mut self, id: InputId) {
        if self.selected != Some(id) {
            *self = Self { selected: Some(id), tab: self.tab, ..Default::default() };
        }
    }

    /// Suit l'entrée cliquée si le panneau est déjà ouvert.
    pub fn follow(&mut self, id: InputId) {
        if self.is_open() {
            self.open(id);
        }
    }

    pub fn show(&mut self, ui: &mut egui::Ui, engine: &Engine, session: &mut Session, snap: &Snapshot) {
        let Some(index) = session.items.iter().position(|i| Some(i.id) == self.selected) else {
            self.selected = None;
            return;
        };
        let id = session.items[index].id;
        let mut config = session.items[index].config.clone();
        ui.horizontal(|ui| {
            let width = ui.available_width() - 34.0;
            let name = egui::TextEdit::singleline(&mut session.items[index].name).desired_width(width);
            ui.add(name).on_hover_text(t("Nom de l'entrée", "Input name"));
            if icons::button(ui, Icon::Cross, theme::MUTED, t("Fermer", "Close")).clicked() {
                self.selected = None;
            }
        });
        ui.horizontal(|ui| {
            for (tab, label) in [(Tab::Picture, "Image"), (Tab::Layers, t("Calques", "Layers"))] {
                ui.selectable_value(&mut self.tab, tab, label);
            }
        });
        ui.separator();
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| match self.tab {
            Tab::Picture => placement_editor(ui, &mut config.placement),
            Tab::Layers => self.layers(ui, session, id, &mut config),
        });
        if snap.preview != Some(id) {
            ui.separator();
            if ui.button(t("Montrer dans l'aperçu", "Show in preview")).clicked() {
                engine.send(Command::Preview(Some(id)));
            }
        }
        session.configure(engine, id, config);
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
    ) {
        let Some(id) = self.selected.filter(|id| snap.preview == Some(*id)) else { return };
        let Some(item) = session.items.iter().find(|i| i.id == id) else { return };
        let mut config = item.config.clone();
        let source = match self.tab {
            Tab::Picture => id,
            Tab::Layers => match config.layers.get(self.layer) {
                Some(l) => l.source,
                None => return,
            },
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
