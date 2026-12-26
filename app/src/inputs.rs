//! La rangée d'entrées : vignettes, commandes de lecture, ajout de fichiers.
use crate::capture::{CaptureDialog, Live};
use crate::files::{Files, Kind};
use crate::i18n::t;
use crate::icons::{self, Icon};
use crate::inspector::Inspector;
use crate::session::{Session, View, colors};
use crate::textures::Textures;
use crate::theme;
use eframe::egui::{self, Align, FontId, Layout, Rect, RichText, Sense, Stroke, StrokeKind, vec2};
use rl_engine::{
    Command, Driver, Engine, InputId, InputInfo, ListStatus, LiveStatus, MIXES, MediaInfo, MediaKind, Mix,
    Phase, Signal, Snapshot, SourceSpec, Status,
};

/// Ce que l'utilisateur demande depuis une vignette.
enum Action {
    Select,
    Tune,
    Replace,
    Reload,
    Remove,
}

#[allow(clippy::too_many_arguments)]
pub fn show(
    ui: &mut egui::Ui,
    engine: &Engine,
    session: &mut Session,
    snap: &Snapshot,
    view: View,
    files: &Files,
    capture: &mut CaptureDialog,
    inspector: &mut Inspector,
    textures: &mut Textures,
) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(t("Entrées", "Inputs")).strong());
        ui.menu_button(t("+ Ajouter", "+ Add"), |ui| {
            for kind in Kind::ALL {
                if ui.button(format!("{}…", kind.label())).clicked() {
                    files.add(ui.ctx(), kind);
                }
            }
            if ui.button(t("Playlist, diaporama…", "Playlist, slideshow…")).clicked() {
                files.list(ui.ctx(), None);
            }
            ui.separator();
            for kind in Live::ALL {
                if ui.button(format!("{}…", kind.label())).clicked() {
                    capture.open(ui.ctx(), kind, None);
                }
            }
            ui.separator();
            let scene = ui.button(t("Composition", "Scene"));
            let hint = t("Fond noir pour assembler des calques", "Black base to stack layers on");
            if scene.on_hover_text(hint).clicked() {
                let id = session.add(engine, SourceSpec::Scene);
                session.mix(engine, Mix::Preview(Some(id)));
                inspector.open(id);
            }
            if ui.button(t("Mire animée", "Test bars")).clicked() {
                session.add(engine, SourceSpec::Bars);
            }
            ui.menu_button(t("Couleur", "Color"), |ui| {
                for (name, c) in colors() {
                    if ui.button(name).clicked() {
                        session.add(engine, SourceSpec::Color(c));
                    }
                }
            });
        });
        ui.colored_label(
            theme::MUTED,
            match (view, session.active) {
                (View::Programs, 0) => {
                    t("Clic : à l'antenne sur le programme 1", "Click: on air on program 1")
                }
                (View::Programs, _) => {
                    t("Clic : à l'antenne sur le programme 2", "Click: on air on program 2")
                }
                _ => t("Clic : aperçu · double-clic : à l'antenne", "Click: preview · double-click: on air"),
            },
        );
    });
    let mut removed = None;
    egui::ScrollArea::horizontal().auto_shrink(false).show(ui, |ui| {
        ui.horizontal_top(|ui| {
            for (n, item) in session.items.iter().enumerate() {
                // Le moteur le découvre à l'image suivante.
                let Some(info) = snap.inputs.iter().find(|i| i.id == item.id) else { continue };
                match tile(ui, engine, session, view, n + 1, &item.name, info, snap, textures) {
                    Some(Action::Remove) => removed = Some(item.id),
                    Some(Action::Replace) if info.live.is_some() => {
                        if let SourceSpec::Capture(c) = &item.spec {
                            capture.open(ui.ctx(), Live::of(c.driver), Some((item.id, c)));
                        }
                    }
                    Some(Action::Reload) => {
                        engine.send(Command::Replace(item.id, item.spec.clone()));
                    }
                    Some(Action::Replace) => files.replace(ui.ctx(), item.id),
                    Some(Action::Tune) => {
                        session.mix(engine, Mix::Preview(Some(item.id)));
                        inspector.open(item.id);
                    }
                    Some(Action::Select) => inspector.follow(item.id),
                    None => {}
                }
            }
        });
    });
    if let Some(id) = removed {
        session.remove(engine, id);
    }
}

/// Pied de vignette : seules les vidéos ont des commandes de lecture.
fn footer(ui: &mut egui::Ui, engine: &Engine, id: InputId, media: &Status, rect: Rect) {
    let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(rect.shrink2(vec2(6.0, 2.0))).id_salt(id));
    ui.horizontal_centered(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        let info = match (&media.phase, &media.info) {
            (Phase::Failed(e), _) => {
                ui.colored_label(theme::WARN, t("Illisible", "Unreadable")).on_hover_text(e);
                return;
            }
            (_, Some(info)) => info,
            _ => {
                ui.colored_label(theme::MUTED, t("Ouverture…", "Opening…"));
                return;
            }
        };
        if info.kind != MediaKind::Video {
            still_footer(ui, info);
            return;
        }
        let (icon, label) = if media.playing {
            (Icon::Pause, t("Pause", "Pause"))
        } else {
            (Icon::Play, t("Lecture", "Play"))
        };
        if icons::button(ui, icon, theme::TEXT, label).clicked() {
            engine.send(Command::Play(id, !media.playing));
        }
        let color = if media.looping { theme::ACCENT } else { theme::MUTED };
        if icons::button(ui, Icon::Loop, color, t("Boucle", "Loop")).clicked() {
            engine.send(Command::Loop(id, !media.looping));
        }
        let left = (info.duration - media.position).max(0.0);
        let color = if media.playing && !media.looping && left < 10.0 { theme::WARN } else { theme::MUTED };
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.label(RichText::new(format!("-{}", clock(left))).color(color).monospace().size(11.0));
            let (bar, r) = ui.allocate_exact_size(vec2(ui.available_width(), 14.0), Sense::click_and_drag());
            let line = Rect::from_center_size(bar.center(), vec2(bar.width(), 4.0));
            ui.painter().rect_filled(line, 2, theme::BG);
            if info.duration > 0.0 {
                let done = (media.position / info.duration).clamp(0.0, 1.0) as f32;
                let filled = Rect::from_min_size(line.min, vec2(line.width() * done, line.height()));
                ui.painter().rect_filled(filled, 2, theme::ACCENT);
                if let Some(p) = r.interact_pointer_pos().filter(|_| r.is_pointer_button_down_on()) {
                    let to = ((p.x - bar.left()) / bar.width()).clamp(0.0, 1.0) as f64;
                    engine.send(Command::Seek(id, to * info.duration));
                }
            }
        });
    });
}

#[allow(clippy::too_many_arguments)]
fn tile(
    ui: &mut egui::Ui,
    engine: &Engine,
    session: &Session,
    view: View,
    number: usize,
    name: &str,
    input: &InputInfo,
    snap: &Snapshot,
    textures: &mut Textures,
) -> Option<Action> {
    let image = vec2(theme::TILE_W, theme::TILE_W * 9.0 / 16.0);
    let (rect, response) =
        ui.allocate_exact_size(image + vec2(0.0, theme::TILE_FOOT + theme::TRANSPORT), Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name));
    let fill = if response.hovered() { theme::CARD_HOVER } else { theme::CARD };
    let p = ui.painter();
    p.rect_filled(rect, theme::RADIUS, fill);
    let top = Rect::from_min_size(rect.min, image);
    textures.paint(p, top, &input.thumbnail);
    let mut title = egui::text::LayoutJob::simple_singleline(
        format!("{number}  {name}"),
        FontId::proportional(13.0),
        theme::TEXT,
    );
    title.wrap = egui::text::TextWrapping::truncate_at_width(image.x - 16.0);
    let title = ui.fonts_mut(|f| f.layout_job(title));
    let at = top.left_bottom() + vec2(8.0, (theme::TILE_FOOT - title.size().y) / 2.0);
    p.galley(at, title, theme::TEXT);
    let tally = if input.on_air {
        Some(theme::LIVE)
    } else {
        let previewed = view != View::Programs && snap.mixes[session.active].preview == Some(input.id);
        previewed.then_some(theme::PREVIEW)
    };
    if let Some(color) = tally {
        p.rect_stroke(rect, theme::RADIUS, Stroke::new(3.0, color), StrokeKind::Inside);
    }
    if snap.mixes[1].enabled {
        // Dans quel programme elle passe.
        for n in (0..MIXES).filter(|n| input.programs[*n]) {
            let at = Rect::from_min_size(top.min + vec2(6.0 + n as f32 * 22.0, 6.0), vec2(20.0, 20.0));
            p.rect_filled(at, 4, theme::LIVE);
            let font = FontId::proportional(13.0);
            p.text(at.center(), egui::Align2::CENTER_CENTER, n + 1, font, theme::TEXT);
        }
    }
    if let Some(live) = &input.live {
        let bottom = Rect::from_min_max(rect.left_bottom() - vec2(0.0, theme::TRANSPORT + 2.0), rect.max);
        live_footer(ui, input.id, live, bottom);
    }
    if let Some(list) = &input.list {
        let bottom = Rect::from_min_max(rect.left_bottom() - vec2(0.0, theme::TRANSPORT + 2.0), rect.max);
        list_footer(ui, engine, input.id, list, bottom);
    }
    if let Some(media) = &input.media {
        let bottom = Rect::from_min_max(rect.left_bottom() - vec2(0.0, theme::TRANSPORT + 2.0), rect.max);
        footer(ui, engine, input.id, media, bottom);
        if media.info.as_ref().is_some_and(|i| i.kind == MediaKind::Audio) {
            let area = Rect::from_center_size(top.center(), vec2(56.0, 40.0));
            icons::draw(ui.painter(), area, Icon::Sound, theme::MUTED);
        }
        if let Some(info) = media.info.as_ref().filter(|i| i.kind == MediaKind::Video) {
            response.clone().on_hover_text(format!(
                "{}×{} · {:.2} {} · {} · {}",
                info.width,
                info.height,
                info.fps,
                t("i/s", "fps"),
                if info.hardware { format!("{} GPU", info.codec) } else { info.codec.clone() },
                clock(info.duration)
            ));
        }
    }
    let mut action = None;
    let hovered = ui.rect_contains_pointer(rect);
    if hovered {
        let corner = Rect::from_min_size(top.right_top() + vec2(-26.0, 4.0), vec2(22.0, 22.0));
        ui.painter().rect_filled(corner, 4, theme::PANEL.gamma_multiply(0.85));
        let mut ui =
            ui.new_child(egui::UiBuilder::new().max_rect(corner.shrink(1.0)).id_salt((input.id, "tune")));
        if icons::button(&mut ui, Icon::Tune, theme::TEXT, t("Régler", "Adjust")).clicked() {
            action = Some(Action::Tune);
        }
    }
    if response.clicked() {
        action = Some(Action::Select);
        session.pick(engine, view, input.id);
    }
    if response.double_clicked() && view != View::Programs {
        session.mix(engine, Mix::Cut);
    }
    response.context_menu(|ui| {
        if ui.button(t("Régler", "Adjust")).clicked() {
            action = Some(Action::Tune);
        }
        let change = if input.live.is_some() {
            t("Changer de source ou de format…", "Change source or format…")
        } else {
            t("Changer de fichier…", "Change file…")
        };
        if (input.media.is_some() || input.live.is_some()) && ui.button(change).clicked() {
            action = Some(Action::Replace);
        }
        if is_page(&input.spec) && ui.button(t("Recharger la page", "Reload page")).clicked() {
            action = Some(Action::Reload);
        }
        // Retirer ce qui est à l'antenne donnerait du noir : jamais par mégarde.
        let button = egui::Button::new(t("Retirer", "Remove"));
        let r = ui.add_enabled(!input.on_air, button);
        if r.on_disabled_hover_text(t("À l'antenne", "On air")).clicked() {
            action = Some(Action::Remove);
        }
    });
    action
}

fn is_page(spec: &SourceSpec) -> bool {
    matches!(spec, SourceSpec::Capture(c) if c.driver == Driver::Web)
}

/// Pied d'une playlist : où elle en est, et de quoi en changer.
fn list_footer(ui: &mut egui::Ui, engine: &Engine, id: InputId, list: &ListStatus, rect: Rect) {
    let mut ui =
        ui.new_child(egui::UiBuilder::new().max_rect(rect.shrink2(vec2(6.0, 2.0))).id_salt((id, "list")));
    ui.horizontal_centered(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        if list.count == 0 {
            ui.colored_label(theme::MUTED, t("Playlist vide", "Empty playlist"));
            return;
        }
        let step = |by: usize| Command::GoTo(id, (list.index + by) % list.count);
        if icons::button(ui, Icon::Previous, theme::TEXT, t("Précédent", "Previous")).clicked() {
            engine.send(step(list.count - 1));
        }
        let (icon, label) = if list.playing {
            (Icon::Pause, t("Pause", "Pause"))
        } else {
            (Icon::Play, t("Lecture", "Play"))
        };
        if icons::button(ui, icon, theme::TEXT, label).clicked() {
            engine.send(Command::Play(id, !list.playing));
        }
        if icons::button(ui, Icon::Next, theme::TEXT, t("Suivant", "Next")).clicked() {
            engine.send(step(1));
        }
        let color = if list.looping { theme::ACCENT } else { theme::MUTED };
        if icons::button(ui, Icon::Loop, color, t("Boucle", "Loop")).clicked() {
            engine.send(Command::Loop(id, !list.looping));
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let left = list.left.map(|l| format!("  -{}", clock(l))).unwrap_or_default();
            let text = format!("{}/{}{left}", list.index + 1, list.count);
            ui.label(RichText::new(text).color(theme::MUTED).monospace().size(11.0));
        });
    });
}

/// Pied d'une source en direct : le signal, ou ce qui cloche.
fn live_footer(ui: &mut egui::Ui, id: InputId, live: &LiveStatus, rect: Rect) {
    let mut ui =
        ui.new_child(egui::UiBuilder::new().max_rect(rect.shrink2(vec2(8.0, 2.0))).id_salt((id, "live")));
    let (color, text, detail) = match &live.signal {
        Signal::Connecting => (theme::MUTED, t("Connexion…", "Connecting…").to_string(), String::new()),
        Signal::Silent => (
            theme::WARN,
            t("Pas de signal", "No signal").to_string(),
            t("L'appareil répond, mais n'envoie pas d'image.", "The device answers but sends no picture.")
                .into(),
        ),
        Signal::Lost(e) => {
            (theme::WARN, t("Injoignable, nouvel essai…", "Unreachable, retrying…").into(), e.clone())
        }
        Signal::Live => (
            theme::PREVIEW,
            // Une page immobile n'a pas de cadence.
            if live.fps == 0.0 {
                format!("{}×{}", live.width, live.height)
            } else {
                format!("{}×{}  {:.1} {}", live.width, live.height, live.fps, t("i/s", "fps"))
            },
            if live.interlaced {
                t("Entrelacé, converti", "Interlaced, converted").into()
            } else {
                String::new()
            },
        ),
    };
    ui.horizontal_centered(|ui| {
        let (dot, _) = ui.allocate_exact_size(vec2(8.0, 8.0), Sense::hover());
        ui.painter().circle_filled(dot.center(), 3.5, color);
        let label = ui.add(egui::Label::new(RichText::new(text).color(theme::MUTED).size(11.0)).truncate());
        if !detail.is_empty() {
            label.on_hover_text(detail);
        }
    });
}

/// Pied d'une image ou d'un son : sa nature et ce qu'il y a à en savoir.
fn still_footer(ui: &mut egui::Ui, info: &MediaInfo) {
    let (icon, text) = match info.kind {
        MediaKind::Audio => (Icon::Sound, format!("{}  {}", t("Son", "Sound"), clock(info.duration))),
        _ => (Icon::Image, format!("Image  {}×{}", info.width, info.height)),
    };
    let (rect, _) = ui.allocate_exact_size(vec2(14.0, 12.0), Sense::hover());
    icons::draw(ui.painter(), rect, icon, theme::MUTED);
    let label = ui.label(RichText::new(text).color(theme::MUTED).size(11.0));
    if info.kind == MediaKind::Audio {
        label.on_hover_text(t("La lecture du son arrive en 0.4.0", "Sound playback comes in 0.4.0"));
    }
}

/// `1:05` ou `1:02:03`.
fn clock(seconds: f64) -> String {
    let s = seconds.round() as u64;
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}
