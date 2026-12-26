//! « + Entrée » : tout ce que l'on peut ajouter, au même endroit.
use crate::capture::{CaptureDialog, Live};
use crate::files::{Files, Kind};
use crate::i18n::t;
use crate::icons::{self, Icon};
use crate::session::{Session, colors};
use crate::theme;
use crate::timer;
use eframe::egui::{self, Color32, FontId, Rect, RichText, Sense, Stroke, StrokeKind, vec2};
use rl_engine::{Driver, Engine, InputId, Mix, SourceSpec, Timer};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, PartialEq)]
enum Page {
    File(Kind),
    List,
    Live(Live),
    Scene,
    Bars,
    Color,
    Timer,
}

impl Page {
    const GROUPS: [&'static [Self]; 3] = [
        &[Self::File(Kind::Video), Self::File(Kind::Image), Self::File(Kind::Sound), Self::List],
        &[
            Self::Live(Live::Device),
            Self::Live(Live::Sound),
            Self::Live(Live::Screen),
            Self::Live(Live::Network),
            Self::Live(Live::Web),
        ],
        &[Self::Timer, Self::Scene, Self::Color, Self::Bars],
    ];

    fn label(self) -> &'static str {
        match self {
            Self::File(k) => k.label(),
            Self::List => t("Playlist, diaporama", "Playlist, slideshow"),
            Self::Live(Live::Device) => t("Caméra, carte, NDI", "Camera, card, NDI"),
            Self::Live(Live::Network) => t("Flux réseau", "Network stream"),
            Self::Live(l) => l.label(),
            Self::Timer => t("Minuteur", "Timer"),
            Self::Scene => t("Composition", "Scene"),
            Self::Bars => t("Mire", "Test bars"),
            Self::Color => t("Couleur", "Color"),
        }
    }

    fn icon(self) -> Icon {
        match self {
            Self::File(Kind::Video) => Icon::Play,
            Self::File(Kind::Image) => Icon::Image,
            Self::File(Kind::Sound) => Icon::Sound,
            Self::List => Icon::List,
            Self::Live(l) => l.icon(),
            Self::Timer => Icon::Timer,
            Self::Scene => Icon::Layers,
            Self::Bars => Icon::Bars,
            Self::Color => Icon::Drop,
        }
    }
}

pub struct Adder {
    open: bool,
    /// Ouvert par le clic en cours : ce même clic ne doit pas le refermer.
    fresh: bool,
    /// Une liste ou une palette était ouverte à l'image précédente.
    popup: bool,
    page: Page,
    live: CaptureDialog,
    color: [u8; 3],
    timer: Timer,
}

impl Default for Adder {
    fn default() -> Self {
        let page = Page::File(Kind::Video);
        Self {
            open: false,
            fresh: false,
            popup: false,
            page,
            live: CaptureDialog::default(),
            color: [40, 90, 200],
            timer: timer::fresh(),
        }
    }
}

/// Entrée qui vient d'être ajoutée.
pub struct Added {
    pub id: InputId,
    /// Un micro s'ajoute coupé : la console doit s'ouvrir.
    pub microphone: bool,
    /// Il reste beaucoup à régler : l'inspecteur doit s'ouvrir.
    pub tune: bool,
}

impl Adder {
    pub fn button(&mut self, ui: &mut egui::Ui) {
        let text = RichText::new(t("+ Entrée", "+ Input")).strong().color(theme::BG);
        let r = ui.add(egui::Button::new(text).fill(theme::ACCENT));
        if r.on_hover_text(t("Vidéo, caméra, micro, page web…", "Video, camera, microphone, web page…"))
            .clicked()
        {
            self.open = !self.open;
            self.fresh = true;
            self.enter(ui.ctx());
        }
    }

    /// Cherche les appareils quand on arrive sur leur page.
    fn enter(&mut self, ctx: &egui::Context) {
        if let (true, Page::Live(kind)) = (self.open, self.page) {
            self.live.open(ctx, kind, None);
        }
    }

    /// `above` : haut de la rangée d'entrées, que la fenêtre ne cache pas.
    pub fn show(
        &mut self,
        ctx: &egui::Context,
        above: f32,
        engine: &Engine,
        session: &mut Session,
        files: &Files,
        recent: &[PathBuf],
    ) -> Option<Added> {
        if !self.open {
            return None;
        }
        let mut added = None;
        let height = (above - 70.0).clamp(220.0, 340.0);
        let r = egui::Window::new("+")
            .id(egui::Id::unique("add input"))
            .title_bar(false)
            .resizable(false)
            .fixed_size(vec2(558.0, height))
            .pivot(egui::Align2::LEFT_BOTTOM)
            .fixed_pos(egui::pos2(8.0, above - 6.0))
            .show(ctx, |ui| {
                ui.set_min_size(vec2(558.0, height));
                ui.horizontal_top(|ui| {
                    ui.vertical(|ui| {
                        ui.set_width(180.0);
                        self.menu(ui);
                    });
                    ui.separator();
                    ui.vertical(|ui| {
                        ui.set_width(360.0);
                        egui::ScrollArea::vertical().auto_shrink(false).max_height(height).show(ui, |ui| {
                            added = self.page(ui, engine, session, files, recent);
                        });
                    });
                });
            });
        let (escape, outside) = ctx.input(|i| {
            let away =
                i.pointer.interact_pos().zip(r.as_ref()).is_some_and(|(p, r)| !r.response.rect.contains(p));
            (i.key_pressed(egui::Key::Escape), i.pointer.any_pressed() && away)
        });
        // Une liste déroulante ouverte se ferme d'abord.
        let popup = {
            let now = egui::Popup::is_any_open(ctx);
            std::mem::replace(&mut self.popup, now) || now
        };
        if added.is_some() || !popup && (escape || outside && !self.fresh) {
            self.open = false;
        }
        self.fresh = false;
        added
    }

    fn menu(&mut self, ui: &mut egui::Ui) {
        ui.spacing_mut().item_spacing.y = 1.0;
        for (n, group) in Page::GROUPS.into_iter().enumerate() {
            if n > 0 {
                ui.add_space(7.0);
            }
            for page in group {
                let on = self.page == *page;
                let (rect, r) = ui.allocate_exact_size(vec2(180.0, 25.0), Sense::click());
                r.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, on, page.label()));
                if on || r.hovered() {
                    let fill = if on { theme::ACCENT.gamma_multiply(0.45) } else { theme::CARD_HOVER };
                    ui.painter().rect_filled(rect, theme::RADIUS, fill);
                }
                let icon = Rect::from_center_size(rect.left_center() + vec2(18.0, 0.0), vec2(13.0, 13.0));
                let color = if on { theme::TEXT } else { theme::MUTED };
                icons::draw(ui.painter(), icon, page.icon(), color);
                ui.painter().text(
                    rect.left_center() + vec2(36.0, 0.0),
                    egui::Align2::LEFT_CENTER,
                    page.label(),
                    FontId::proportional(13.0),
                    theme::TEXT,
                );
                if r.clicked() && !on {
                    self.page = *page;
                    self.enter(ui.ctx());
                }
            }
        }
    }

    fn page(
        &mut self,
        ui: &mut egui::Ui,
        engine: &Engine,
        session: &mut Session,
        files: &Files,
        recent: &[PathBuf],
    ) -> Option<Added> {
        let previewed = |session: &mut Session, spec| {
            let id = session.add(engine, spec);
            session.mix(engine, Mix::Preview(Some(id)));
            Some(Added { id, microphone: false, tune: false })
        };
        ui.label(RichText::new(self.page.label()).strong().size(15.0));
        ui.add_space(4.0);
        let hint = |ui: &mut egui::Ui, text| _ = ui.colored_label(theme::MUTED, text);
        match self.page {
            Page::File(kind) => {
                if ui.button(t("Parcourir…", "Browse…")).clicked() {
                    files.add(ui.ctx(), kind);
                    self.open = false;
                }
                hint(
                    ui,
                    t(
                        "Ou glisse tes fichiers n'importe où dans la fenêtre.",
                        "Or drop your files anywhere in the window.",
                    ),
                );
                let list: Vec<_> = recent.iter().filter(|p| kind.accepts(p)).collect();
                if let Some(p) = recent_files(ui, &list) {
                    return previewed(session, SourceSpec::File(p));
                }
            }
            Page::List => {
                hint(
                    ui,
                    t(
                        "Des vidéos et des images qui se suivent, avec ou sans fondu.",
                        "Videos and pictures one after another, with or without crossfade.",
                    ),
                );
                if ui.button(t("Choisir les fichiers…", "Choose files…")).clicked() {
                    files.list(ui.ctx(), None);
                    self.open = false;
                }
            }
            Page::Live(_) => {
                let id = self.live.content(ui, engine, session)?;
                let item = session.items.iter().find(|i| i.id == id);
                let microphone = item
                    .is_some_and(|i| matches!(&i.spec, SourceSpec::Capture(c) if c.driver == Driver::Sound));
                return Some(Added { id, microphone, tune: false });
            }
            Page::Timer => {
                let added = previewed(session, timer::page(ui, &mut self.timer)?)?;
                return Some(Added { tune: true, ..added });
            }
            Page::Scene => {
                hint(
                    ui,
                    t(
                        "Un fond noir sur lequel poser d'autres entrées : écran partagé, incrustation, logo…",
                        "A black base to place other inputs on: split screen, picture in picture, logo…",
                    ),
                );
                if ui.button(t("Créer", "Create")).clicked() {
                    return previewed(session, SourceSpec::Scene);
                }
            }
            Page::Bars => {
                hint(
                    ui,
                    t(
                        "Fixe : régler les couleurs, les bords et la netteté d'un écran.",
                        "Still: set the colors, edges and sharpness of a screen.",
                    ),
                );
                if ui.button(t("Mire fixe", "Still bars")).clicked() {
                    return previewed(session, SourceSpec::TestCard);
                }
                ui.add_space(6.0);
                hint(
                    ui,
                    t(
                        "Animée : vérifier d'un coup d'œil que rien n'est figé.",
                        "Moving: see at a glance that nothing is frozen.",
                    ),
                );
                if ui.button(t("Mire animée", "Moving bars")).clicked() {
                    return previewed(session, SourceSpec::Bars);
                }
            }
            Page::Color => {
                let mut chosen = None;
                ui.horizontal_wrapped(|ui| {
                    for (name, [r, g, b]) in colors() {
                        let (rect, response) = ui.allocate_exact_size(vec2(78.0, 48.0), Sense::click());
                        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name));
                        ui.painter().rect_filled(rect, theme::RADIUS, Color32::from_rgb(r, g, b));
                        let edge = if response.hovered() { theme::ACCENT } else { theme::CARD_HOVER };
                        let stroke = Stroke::new(1.5, edge);
                        ui.painter().rect_stroke(rect, theme::RADIUS, stroke, StrokeKind::Inside);
                        if response.on_hover_text(name).clicked() {
                            chosen = Some([r, g, b]);
                        }
                    }
                });
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.label(t("Une autre couleur", "Another color"));
                    ui.color_edit_button_srgb(&mut self.color);
                    if ui.button(t("Ajouter", "Add")).clicked() {
                        chosen = Some(self.color);
                    }
                });
                if let Some(c) = chosen {
                    return previewed(session, SourceSpec::Color(c));
                }
            }
        }
        None
    }
}

/// Fichiers déjà utilisés, le plus récent en haut. Rend celui que l'on choisit.
fn recent_files(ui: &mut egui::Ui, list: &[&PathBuf]) -> Option<PathBuf> {
    if list.is_empty() {
        return None;
    }
    ui.add_space(6.0);
    ui.label(RichText::new(t("Récents", "Recent")).strong());
    ui.spacing_mut().item_spacing.y = 1.0;
    let mut chosen = None;
    for path in list {
        let name = |p: &Path| p.file_name().unwrap_or(p.as_os_str()).to_string_lossy().into_owned();
        let folder = path.parent().map(name).unwrap_or_default();
        let row = egui::Button::new(name(path)).fill(Color32::TRANSPARENT).truncate();
        let row = row.right_text(RichText::new(folder).color(theme::MUTED).size(11.0));
        let r = ui.add_sized(vec2(ui.available_width() - 6.0, 24.0), row);
        if r.on_hover_text(path.display().to_string()).clicked() {
            chosen = Some(path.to_path_buf());
        }
    }
    chosen
}
