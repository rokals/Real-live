//! Réglages et commandes des minuteurs : décompte, chronomètre, compte à rebours
//! vers une heure et horloge.
use crate::i18n::t;
use crate::icons::{self, Icon};
use crate::session::Session;
use crate::theme;
use eframe::egui::{self, Align, Color32, DragValue, Layout, Rect, RichText, Sense, Ui, vec2};
use jiff::{Timestamp, ToSpan, ZonedDateTime, tz::TimeZone};
use rl_engine::{
    Backdrop, Command, Engine, Face, InputId, Paint, Sign, SourceSpec, Stage, Timer, TimerFormat, TimerKind,
    TimerOrder, TimerStatus,
};

const KINDS: [TimerKind; 4] = [TimerKind::Down, TimerKind::Up, TimerKind::Until, TimerKind::Clock];

/// Hauteur d'une ligne : tout ce qui s'y trouve est centré.
const ROW: f32 = 25.0;

/// Réglages d'un minuteur tout neuf.
pub fn fresh() -> Timer {
    Timer { day: if crate::i18n::french() { 'j' } else { 'd' }, target: next_hour(), ..Default::default() }
}

fn kind_name(k: TimerKind) -> &'static str {
    match k {
        TimerKind::Down => t("Décompte", "Countdown"),
        TimerKind::Up => t("Chronomètre", "Stopwatch"),
        TimerKind::Until => t("Vers une heure", "Until a time"),
        TimerKind::Clock => t("Horloge", "Clock"),
    }
}

/// Nom d'une entrée tant qu'on ne lui en donne pas un.
pub fn name(timer: &Timer) -> String {
    match timer.kind {
        TimerKind::Down => format!("{} {}", kind_name(timer.kind), short(timer.seconds)),
        TimerKind::Until => format!("{} {}", t("Jusqu'à", "Until"), local(timer.target).strftime("%H:%M")),
        k => kind_name(k).into(),
    }
}

/// « 15 min », « 1 h 30 », « 45 s ».
fn short(seconds: u32) -> String {
    let (h, m, s) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    match (h, m, s) {
        (0, 0, s) => format!("{s} s"),
        (0, m, 0) => format!("{m} min"),
        (0, m, s) => format!("{m} min {s}"),
        (h, 0, 0) => format!("{h} h"),
        (h, m, _) => format!("{h} h {m:02}"),
    }
}

fn local(target: i64) -> ZonedDateTime {
    Timestamp::from_second(target).unwrap_or_default().to_zoned_datetime(TimeZone::system())
}

/// Prochaine heure pile.
fn next_hour() -> i64 {
    let now = Timestamp::now().as_second();
    let z = local(now);
    now - z.minute() as i64 * 60 - z.second() as i64 + 3600
}

/// Choix du genre, avec ce qu'il fait.
pub fn kinds(ui: &mut Ui, timer: &mut Timer) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        for k in KINDS {
            if ui.selectable_label(timer.kind == k, kind_name(k)).clicked() {
                // Un chronomètre n'a pas de limite tant qu'on ne lui en donne pas.
                match (timer.kind, k) {
                    (_, TimerKind::Up) => timer.seconds = 0,
                    (TimerKind::Up, TimerKind::Down) => timer.seconds = Timer::default().seconds,
                    _ => {}
                }
                timer.kind = k;
            }
        }
    });
    let text = match timer.kind {
        TimerKind::Down => {
            t("Part d'une durée et descend jusqu'à zéro.", "Starts from a length and goes down.")
        }
        TimerKind::Up => t("Part de zéro et monte.", "Starts from zero and goes up."),
        TimerKind::Until => {
            t("Descend vers une heure, lue sur l'ordinateur.", "Goes down to a time, read on the computer.")
        }
        TimerKind::Clock => t("L'heure qu'il est.", "The current time."),
    };
    ui.colored_label(theme::MUTED, text);
}

fn duration(ui: &mut Ui, seconds: &mut u32) {
    let mut parts = [*seconds / 3600, *seconds / 60 % 60, *seconds % 60];
    let limits = [99, 59, 59];
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        for (n, unit) in [" h", " min", " s"].into_iter().enumerate() {
            let drag = DragValue::new(&mut parts[n]).range(0..=limits[n]).speed(0.1).suffix(unit);
            ui.add_sized(vec2(56.0, ROW), drag);
        }
    });
    *seconds = parts[0] * 3600 + parts[1] * 60 + parts[2];
}

fn presets(ui: &mut Ui, seconds: &mut u32) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        for m in [5, 10, 15, 30, 60] {
            if ui.small_button(format!("{m} min")).clicked() {
                *seconds = m * 60;
            }
        }
    });
}

/// « aujourd'hui », « demain », ou la date.
fn day_name(z: &ZonedDateTime) -> String {
    let today = ZonedDateTime::now().date();
    let french = ["lun.", "mar.", "mer.", "jeu.", "ven.", "sam.", "dim."];
    let english = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
    if z.date() == today {
        return t("aujourd'hui", "today").into();
    }
    if today.tomorrow().is_ok_and(|d| d == z.date()) {
        return t("demain", "tomorrow").into();
    }
    let n = z.weekday().to_monday_zero_offset() as usize;
    let day = if crate::i18n::french() { french[n] } else { english[n] };
    format!("{day} {}", z.strftime(if crate::i18n::french() { "%d/%m/%y" } else { "%Y-%m-%d" }))
}

fn target(ui: &mut Ui, target: &mut i64) {
    let z = local(*target);
    let mut new = None;
    let wide = ui.available_width() > 345.0;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        let mut parts = [z.hour(), z.minute(), z.second()];
        let limits = [23, 59, 59];
        for (n, unit) in [" h", " min", " s"].into_iter().enumerate() {
            let drag = DragValue::new(&mut parts[n]).range(0..=limits[n]).speed(0.1).suffix(unit);
            ui.add_sized(vec2(56.0, ROW), drag);
        }
        let changed = z.with().hour(parts[0]).minute(parts[1]).second(parts[2]).build();
        new = changed.ok().filter(|n| *n != z);
        if wide {
            ui.add_space(6.0);
        } else {
            ui.end_row();
        }
        let step = |days: i64| z.checked_add(days.days()).ok();
        if icons::button(ui, Icon::Previous, theme::TEXT, t("La veille", "Day before")).clicked() {
            new = step(-1);
        }
        ui.add_sized(vec2(94.0, ROW), egui::Label::new(day_name(&z)));
        if icons::button(ui, Icon::Next, theme::TEXT, t("Le lendemain", "Day after")).clicked() {
            new = step(1);
        }
    });
    if let Some(n) = new {
        *target = n.timestamp().as_second();
    }
    let now = Timestamp::now().as_second();
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        ui.colored_label(theme::MUTED, t("Dans", "In"));
        for m in [5, 10, 15, 30] {
            if ui.small_button(format!("{m} min")).clicked() {
                *target = now + m * 60;
            }
        }
        if ui.small_button(t("Heure pile", "On the hour")).clicked() {
            *target = next_hour();
        }
    });
    if *target < now {
        ui.horizontal_wrapped(|ui| {
            ui.colored_label(theme::WARN, t("Cette heure est passée.", "This time has passed."));
            let tomorrow = (0..4000).filter_map(|d| local(*target).checked_add(d.days()).ok());
            let next = tomorrow.map(|z| z.timestamp().as_second()).find(|s| *s > now);
            if let Some(next) = next
                && ui.small_button(t("La prochaine fois", "Next time")).clicked()
            {
                *target = next;
            }
        });
    }
}

/// La durée, la date ou la limite.
pub fn time(ui: &mut Ui, timer: &mut Timer) {
    match timer.kind {
        TimerKind::Down => {
            duration(ui, &mut timer.seconds);
            presets(ui, &mut timer.seconds);
        }
        TimerKind::Until => target(ui, &mut timer.target),
        TimerKind::Up => {
            let mut limited = timer.seconds > 0;
            ui.horizontal_wrapped(|ui| {
                if ui.checkbox(&mut limited, t("Temps accordé", "Time allowed")).changed() {
                    timer.seconds = if limited { Timer::default().seconds } else { 0 };
                }
                if limited {
                    duration(ui, &mut timer.seconds);
                }
            });
        }
        TimerKind::Clock => {}
    }
}

/// Ce qui se passe à zéro.
pub fn end(ui: &mut Ui, timer: &mut Timer) {
    if timer.kind == TimerKind::Clock || timer.kind == TimerKind::Up && timer.seconds == 0 {
        return;
    }
    ui.horizontal_wrapped(|ui| {
        let label = t("Continuer après la fin", "Keep counting past the end");
        ui.checkbox(&mut timer.overtime, label).on_hover_text(t(
            "Compte le temps dépassé. Décoché, il s'arrête à zéro.",
            "Counts the overtime. Unticked, it stops at zero.",
        ));
        if timer.overtime && timer.kind != TimerKind::Up {
            ui.spacing_mut().item_spacing.x = 3.0;
            for (sign, text) in [(Sign::Minus, "-0:05"), (Sign::Plus, "+0:05"), (Sign::None, "0:05")] {
                ui.selectable_value(&mut timer.sign, sign, text);
            }
        }
    });
}

fn color(ui: &mut Ui, value: &mut [u8; 3], name: &str) {
    ui.color_edit_button_srgb(value).on_hover_text(name);
    ui.label(name);
}

pub fn colors(ui: &mut Ui, timer: &mut Timer) {
    if timer.kind == TimerKind::Clock {
        return;
    }
    ui.horizontal(|ui| {
        let hint = t(
            "Vert tant qu'il reste du temps, rouge une fois dépassé.",
            "Green while on time, red once over.",
        );
        ui.checkbox(&mut timer.colors, t("Couleurs selon le temps", "Colors follow the time"))
            .on_hover_text(hint);
        if timer.colors {
            ui.spacing_mut().item_spacing.x = 0.0;
            ui.selectable_value(&mut timer.paint, Paint::Text, t("Texte", "Text"));
            ui.selectable_value(&mut timer.paint, Paint::Background, t("Fond", "Background"));
        }
    });
    if timer.colors {
        ui.horizontal(|ui| {
            color(ui, &mut timer.fine, t("À temps", "On time"));
            ui.add_space(6.0);
            color(ui, &mut timer.late, t("Dépassé", "Over"));
        });
    }
}

fn warning(ui: &mut Ui, timer: &mut Timer) {
    if !timer.colors || timer.kind == TimerKind::Clock || timer.kind == TimerKind::Up && timer.seconds == 0 {
        return;
    }
    ui.horizontal(|ui| {
        let mut on = timer.warning > 0;
        if ui.checkbox(&mut on, t("Prévenir avant la fin", "Warn before the end")).changed() {
            timer.warning = if on { 60 } else { 0 };
        }
        if on {
            ui.color_edit_button_srgb(&mut timer.soon);
            let drag = DragValue::new(&mut timer.warning).range(1..=3600).speed(0.5).suffix(" s");
            ui.add(drag);
        }
    });
}

pub fn background(ui: &mut Ui, timer: &mut Timer) {
    let shape = |ui: &mut Ui, timer: &mut Timer| {
        ui.selectable_value(&mut timer.backdrop, Backdrop::Whole, t("Image", "Picture"))
            .on_hover_text(t("Toute l'image", "The whole picture"));
        ui.selectable_value(&mut timer.backdrop, Backdrop::Label, t("Étiquette", "Label"))
            .on_hover_text(t("Autour du texte seulement", "Around the text only"));
    };
    let wide = ui.available_width() > 345.0;
    ui.horizontal(|ui| {
        ui.label(t("Fond", "Background"));
        // Peint par les couleurs d'état, il n'a pas la sienne.
        let own = !(timer.colors && timer.paint == Paint::Background && timer.kind != TimerKind::Clock);
        ui.add_enabled_ui(own, |ui| ui.color_edit_button_srgb(&mut timer.background));
        ui.spacing_mut().slider_width = if wide { 64.0 } else { 110.0 };
        let mut percent = timer.opacity * 100.0;
        let slider = egui::Slider::new(&mut percent, 0.0..=100.0).fixed_decimals(0).suffix(" %");
        let hint = t("0 % : transparent, à poser sur une image.", "0 %: transparent, to lay over a picture.");
        if ui.add(slider).on_hover_text(hint).changed() {
            timer.opacity = percent / 100.0;
        }
        if wide {
            shape(ui, timer);
        }
    });
    if !wide {
        ui.horizontal(|ui| {
            ui.add_space(38.0);
            shape(ui, timer);
        });
    }
}

/// Le reste : ce que fait le minuteur tout seul.
fn automation(ui: &mut Ui, timer: &mut Timer) {
    if matches!(timer.kind, TimerKind::Down | TimerKind::Up) {
        ui.checkbox(&mut timer.auto, t("Démarrer en arrivant à l'antenne", "Start when going on air"));
    }
    if timer.kind == TimerKind::Clock || timer.kind == TimerKind::Up && timer.seconds == 0 {
        return;
    }
    let hint = t(
        "À zéro, s'il est à l'antenne, l'aperçu prend sa place : la première caméra d'un stream, par exemple.",
        "At zero, if on air, the preview takes its place: the first camera of a stream, for instance.",
    );
    ui.checkbox(&mut timer.next, t("À la fin, passer à l'aperçu", "At the end, go to preview"))
        .on_hover_text(hint);
    ui.checkbox(&mut timer.blink, t("Clignoter une fois la fin passée", "Blink once over"));
    if !timer.overtime {
        ui.horizontal_wrapped(|ui| {
            ui.label(t("À la fin, écrire", "At the end, show"));
            let edit = egui::TextEdit::singleline(&mut timer.end).desired_width(150.0);
            ui.add(edit.hint_text(t("C'est parti !", "Here we go!")));
        });
    }
}

fn look(ui: &mut Ui, timer: &mut Timer) {
    background(ui, timer);
    egui::Grid::new("timer look").num_columns(2).spacing([10.0, 7.0]).show(ui, |ui| {
        ui.label(t("Titre", "Title"));
        let edit = egui::TextEdit::singleline(&mut timer.title).desired_width(200.0);
        ui.add(edit.hint_text(t("Le live commence dans", "Live starts in")));
        ui.end_row();
        ui.label(t("Texte", "Text"));
        ui.horizontal(|ui| {
            let own = !timer.colors || timer.paint == Paint::Background || timer.kind == TimerKind::Clock;
            ui.add_enabled_ui(own, |ui| ui.color_edit_button_srgb(&mut timer.text));
            ui.spacing_mut().slider_width = 76.0;
            let mut percent = timer.size * 100.0;
            let slider = egui::Slider::new(&mut percent, 4.0..=80.0).fixed_decimals(0).suffix(" %");
            if ui.add(slider).on_hover_text(t("Hauteur des chiffres", "Digit height")).changed() {
                timer.size = percent / 100.0;
            }
            ui.checkbox(&mut timer.shadow, t("Ombre", "Shadow"));
        });
        ui.end_row();
        ui.label(t("Police", "Font"));
        ui.horizontal(|ui| {
            for (face, name) in [
                (Face::Modern, t("Moderne", "Modern")),
                (Face::Condensed, t("Étroite", "Condensed")),
                (Face::Digital, t("Digitale", "Digital")),
            ] {
                ui.selectable_value(&mut timer.face, face, name);
            }
        });
        ui.end_row();
        ui.label(t("Place", "Position"));
        places(ui, &mut timer.place);
        ui.end_row();
        if timer.kind == TimerKind::Clock {
            return;
        }
        ui.label(t("Format", "Format"));
        ui.horizontal(|ui| {
            let formats = [
                (TimerFormat::Auto, t("Auto", "Auto")),
                (TimerFormat::Hours, "h:mm:ss"),
                (TimerFormat::Minutes, "mm:ss"),
                (TimerFormat::Seconds, "s"),
            ];
            let name = formats.iter().find(|f| f.0 == timer.format).map_or("", |f| f.1);
            egui::ComboBox::from_id_salt("format").width(80.0).selected_text(name).show_ui(ui, |ui| {
                for (f, name) in formats {
                    ui.selectable_value(&mut timer.format, f, name);
                }
            });
            ui.checkbox(&mut timer.tenths, t("Dixièmes", "Tenths"));
        });
        ui.end_row();
    });
}

/// Neuf places, comme sur l'image.
fn places(ui: &mut Ui, place: &mut [f32; 2]) {
    let (area, r) = ui.allocate_exact_size(vec2(72.0, 40.5), Sense::click());
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, t("Place", "Position")));
    ui.painter().rect_filled(area, 3, theme::BG);
    let cell = area.size() / 3.0;
    for n in 0..9 {
        let (x, y) = (n % 3, n / 3);
        let rect = Rect::from_min_size(area.min + vec2(x as f32, y as f32) * cell, cell);
        let at = [x as f32 / 2.0, y as f32 / 2.0];
        let on = *place == at;
        let over = r.hover_pos().is_some_and(|p| rect.contains(p));
        let color = match (on, over) {
            (true, _) => theme::ACCENT,
            (_, true) => theme::MUTED,
            _ => theme::CARD_HOVER,
        };
        ui.painter().rect_filled(rect.shrink(3.0), 2, color);
        if r.interact_pointer_pos().is_some_and(|p| r.clicked() && rect.contains(p)) {
            *place = at;
        }
    }
}

/// Commandes : marche, remise à zéro, plus ou moins une minute. Rend les réglages
/// s'ils changent.
fn controls(ui: &mut Ui, engine: &Engine, id: InputId, timer: &Timer, s: &TimerStatus) -> Option<Timer> {
    let mut new = None;
    let manual = matches!(timer.kind, TimerKind::Down | TimerKind::Up);
    if manual {
        // Arrêté à zéro : lancer repart du début.
        let going = s.state.running && !(s.stage == Stage::Late && !timer.overtime);
        let (icon, label) =
            if going { (Icon::Pause, t("Pause", "Pause")) } else { (Icon::Play, t("Lancer", "Start")) };
        if icons::button(ui, icon, theme::TEXT, label).clicked() {
            engine.send(Command::Play(id, !going));
        }
        if icons::button(ui, Icon::Previous, theme::TEXT, t("Remettre au départ", "Reset")).clicked() {
            engine.send(Command::Timer(id, TimerOrder::Reset));
        }
    }
    if timer.kind == TimerKind::Clock {
        return None;
    }
    for (text, by, hint) in [
        ("-1", -60, t("Une minute de moins", "One minute less")),
        ("+1", 60, t("Une minute de plus", "One minute more")),
    ] {
        let button = egui::Button::new(RichText::new(text).size(11.0)).small().min_size(vec2(22.0, 18.0));
        if ui.add_sized(vec2(24.0, 18.0), button).on_hover_text(hint).clicked() {
            if manual {
                engine.send(Command::Timer(id, TimerOrder::Add(by as f64)));
            } else {
                new = Some(Timer { target: timer.target + by, ..timer.clone() });
            }
        }
    }
    new
}

/// Couleur de l'état dans l'interface, où le rouge est gardé pour l'antenne.
fn shade(timer: &Timer, s: &TimerStatus) -> Color32 {
    let idle = matches!(timer.kind, TimerKind::Down | TimerKind::Up) && !s.state.running;
    match s.stage {
        Stage::Fine if idle => theme::MUTED,
        Stage::Fine => theme::PREVIEW,
        Stage::Soon | Stage::Late => theme::WARN,
    }
}

/// Pied de la vignette. Rend les réglages s'ils changent.
pub fn footer(
    ui: &mut Ui,
    engine: &Engine,
    id: InputId,
    timer: &Timer,
    s: &TimerStatus,
    rect: Rect,
) -> Option<Timer> {
    let area = egui::UiBuilder::new().max_rect(rect.shrink2(vec2(6.0, 2.0))).id_salt((id, "timer"));
    let mut ui = ui.new_child(area);
    let done = ui.horizontal_centered(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        let new = controls(ui, engine, id, timer, s);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let text = RichText::new(&*s.text).color(shade(timer, s)).monospace().size(11.0);
            ui.add(egui::Label::new(text).truncate());
        });
        new
    });
    done.inner
}

/// Dans l'inspecteur : le temps, puis l'allure.
pub fn time_section(
    ui: &mut Ui,
    engine: &Engine,
    session: &mut Session,
    id: InputId,
    s: Option<&TimerStatus>,
) {
    let Some(mut timer) = session.timer(id) else { return };
    ui.spacing_mut().interact_size.y = ROW;
    if let Some(s) = s {
        ui.horizontal(|ui| {
            let new = controls(ui, engine, id, &timer, s);
            ui.label(RichText::new(&*s.text).color(shade(&timer, s)).monospace().size(18.0));
            timer = new.unwrap_or_else(|| timer.clone());
        });
        ui.add_space(4.0);
    }
    kinds(ui, &mut timer);
    time(ui, &mut timer);
    end(ui, &mut timer);
    automation(ui, &mut timer);
    session.edit_timer(engine, id, timer);
}

pub fn look_section(ui: &mut Ui, engine: &Engine, session: &mut Session, id: InputId) {
    let Some(mut timer) = session.timer(id) else { return };
    ui.spacing_mut().interact_size.y = ROW;
    colors(ui, &mut timer);
    warning(ui, &mut timer);
    look(ui, &mut timer);
    session.edit_timer(engine, id, timer);
}

/// Page « Minuteur » de « + Entrée ». Rend la source une fois validée.
pub fn page(ui: &mut Ui, timer: &mut Timer) -> Option<SourceSpec> {
    ui.spacing_mut().interact_size.y = ROW;
    kinds(ui, timer);
    time(ui, timer);
    ui.add_space(4.0);
    end(ui, timer);
    colors(ui, timer);
    background(ui, timer);
    ui.add_space(8.0);
    let button = egui::Button::new(RichText::new(t("Ajouter le minuteur", "Add the timer")).strong());
    let hint = t("Le reste se règle ensuite dans l'inspecteur.", "The rest is in the inspector.");
    let added = ui.add(button).on_hover_text(hint).clicked();
    added.then(|| SourceSpec::Timer(Box::new(timer.clone())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_say_what_it_counts() {
        assert_eq!([45, 900, 90, 7200, 5400].map(short), ["45 s", "15 min", "1 min 30", "2 h", "1 h 30"]);
        let next = local(next_hour());
        assert_eq!((next.minute(), next.second()), (0, 0));
        let ahead = next_hour() - Timestamp::now().as_second();
        assert!((1..=3600).contains(&ahead), "{ahead}");
    }
}
