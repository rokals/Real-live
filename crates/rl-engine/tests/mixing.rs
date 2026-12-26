//! Vérifie ce qui sort vraiment à l'antenne, pixel par pixel.
use rl_engine::*;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const W: usize = 320;
const RED: SourceSpec = SourceSpec::Color([255, 0, 0]);
const BLUE: SourceSpec = SourceSpec::Color([0, 0, 255]);
const GREEN: SourceSpec = SourceSpec::Color([0, 255, 0]);

struct Rig {
    engine: Engine,
    device: wgpu::Device,
    queue: wgpu::Queue,
}

fn rig() -> Option<Rig> {
    let (device, queue) = rl_gpu::headless_device()?;
    let engine = Engine::start(device.clone(), queue.clone(), VideoFormat::new(320, 180, 50, 1), |_| {});
    Some(Rig { engine, device, queue })
}

impl Rig {
    fn mix(&self, n: usize, c: Mix) {
        self.engine.mix(n, c);
    }

    fn send(&self, c: Command) {
        self.engine.send(c);
    }

    fn until(&self, what: &str, ok: impl Fn(&Snapshot) -> bool) {
        let t = Instant::now();
        while !ok(&self.engine.snapshot()) {
            assert!(self.engine.is_alive(), "moteur arrêté");
            assert!(t.elapsed() < Duration::from_secs(10), "délai dépassé : {what}");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// Laisse passer assez d'images pour que les commandes envoyées soient à l'écran.
    fn settle(&self) {
        let n = self.engine.snapshot().stats.frames;
        self.until("rendu", |s| s.stats.frames > n + 3);
    }

    fn pixels(&self, preview: bool) -> impl Fn(f32, f32) -> [u8; 3] + use<> {
        self.settle();
        let s = self.engine.snapshot();
        let target = if preview { &s.mixes[0].preview_target } else { &s.mixes[0].program_target };
        let px = rl_gpu::read_rgba(&self.device, &self.queue, target);
        move |x, y| {
            let i = ((y * 179.0) as usize * W + (x * 319.0) as usize) * 4;
            [px[i], px[i + 1], px[i + 2]]
        }
    }

    /// Rouge à l'antenne, bleu en aperçu.
    fn red_and_blue(&self) -> (InputId, InputId) {
        let (a, b) = (self.engine.add(RED), self.engine.add(BLUE));
        self.mix(0, Mix::CutTo(Some(a)));
        self.mix(0, Mix::Preview(Some(b)));
        (a, b)
    }

    fn media(&self, id: InputId) -> Status {
        self.engine.snapshot().inputs.iter().find(|i| i.id == id).unwrap().media.clone().unwrap()
    }
}

fn near(a: [u8; 3], b: [u8; 3]) {
    assert!(a.iter().zip(b).all(|(a, b)| a.abs_diff(b) <= 3), "{a:?} attendu {b:?}");
}

fn video(dir: &Path, name: &str, args: &str) -> Option<PathBuf> {
    let out = dir.join(name);
    let s = std::process::Command::new("ffmpeg")
        .args(["-v", "error", "-y"])
        .args(args.split_whitespace())
        .arg(&out)
        .status()
        .ok()?;
    assert!(s.success());
    Some(out)
}

#[test]
fn cut_swaps_preview_and_program() {
    let Some(r) = rig() else { return };
    let (a, b) = r.red_and_blue();
    near(r.pixels(false)(0.5, 0.5), [255, 0, 0]);
    near(r.pixels(true)(0.5, 0.5), [0, 0, 255]);
    r.mix(0, Mix::Cut);
    r.until("échange", |s| s.mixes[0].program == Some(b) && s.mixes[0].preview == Some(a));
    near(r.pixels(false)(0.5, 0.5), [0, 0, 255]);
}

#[test]
fn auto_takes_the_chosen_time_then_swaps() {
    let Some(r) = rig() else { return };
    let (a, b) = r.red_and_blue();
    r.mix(0, Mix::SetTransition(TransitionConfig { duration_ms: 600, ..Default::default() }));
    r.mix(0, Mix::Auto);
    r.until("départ", |s| s.mixes[0].transition.is_some());
    let t = Instant::now();
    r.until("arrivée", |s| s.mixes[0].transition.is_none());
    let took = t.elapsed().as_millis();
    assert!((500..3000).contains(&took), "{took} ms");
    let s = r.engine.snapshot();
    assert_eq!((s.mixes[0].program, s.mixes[0].preview), (Some(b), Some(a)));
}

#[test]
fn t_bar_holds_each_transition_halfway() {
    let Some(r) = rig() else { return };
    r.red_and_blue();
    let (red, blue) = ([255, 0, 0], [0, 0, 255]);
    use {Direction::*, TransitionKind::*};
    // (transition, sens, couleur à gauche, au centre haut, à droite)
    let half = [128, 0, 128];
    for (kind, direction, left, top, right) in [
        (Fade, Left, half, half, half),
        (Wipe, Right, blue, blue, red),
        (Wipe, Left, red, red, blue),
        (Wipe, Down, blue, blue, blue),
        (Push, Left, red, red, blue),
        (Push, Down, blue, blue, blue),
        (Zoom, Left, red, red, red),
    ] {
        r.mix(0, Mix::SetTransition(TransitionConfig { kind, direction, ..Default::default() }));
        r.mix(0, Mix::TBar(0.5));
        let at = r.pixels(false);
        near(at(0.1, 0.4), left);
        near(at(0.45, 0.1), top);
        near(at(0.9, 0.4), right);
        if kind == Zoom {
            near(at(0.5, 0.5), blue);
        }
        // Ramenée à zéro : rien n'a changé.
        r.mix(0, Mix::TBar(0.0));
        near(r.pixels(false)(0.5, 0.5), red);
    }
    r.mix(0, Mix::TBar(0.3));
    r.mix(0, Mix::TBar(1.0));
    near(r.pixels(false)(0.5, 0.5), blue);
}

#[test]
fn removing_the_incoming_input_keeps_the_program() {
    let Some(r) = rig() else { return };
    let (a, b) = r.red_and_blue();
    r.mix(0, Mix::TBar(0.5));
    r.until("transition", |s| s.mixes[0].transition.is_some());
    r.send(Command::Remove(b));
    r.until("retrait", |s| s.inputs.len() == 1);
    let s = r.engine.snapshot();
    assert_eq!((s.mixes[0].program, s.mixes[0].preview, s.mixes[0].transition), (Some(a), None, None));
    near(r.pixels(false)(0.5, 0.5), [255, 0, 0]);
}

#[test]
fn layers_compose_a_picture_in_picture() {
    let Some(r) = rig() else { return };
    let (a, b) = r.red_and_blue();
    let green = r.engine.add(GREEN);
    let layer = |source, x| Layer {
        source,
        placement: Placement { border: 0.02, ..Placement::at(x, 0.25, 0.3) },
        visible: true,
    };
    let mut config = InputConfig { layers: vec![layer(b, 0.25), layer(green, 0.75)], ..Default::default() };
    r.send(Command::Configure(a, Box::new(config.clone())));
    let at = r.pixels(false);
    near(at(0.25, 0.25), [0, 0, 255]);
    near(at(0.75, 0.25), [0, 255, 0]);
    near(at(0.75, 0.75), [255, 0, 0]);
    // Le cadre blanc, juste au bord gauche du premier calque.
    near(at(0.104, 0.25), [255, 255, 255]);
    let on_air = |s: &Snapshot| s.inputs.iter().filter(|i| i.on_air).count();
    r.until("tous à l'antenne", |s| on_air(s) == 3);
    config.layers[1].visible = false;
    r.send(Command::Configure(a, Box::new(config)));
    r.until("calque masqué", |s| on_air(s) == 2);
    near(r.pixels(false)(0.75, 0.25), [255, 0, 0]);
}

#[test]
fn overlay_and_black_cover_the_program() {
    let Some(r) = rig() else { return };
    r.red_and_blue();
    let green = r.engine.add(GREEN);
    let config = OverlayConfig { source: Some(green), placement: Placement::at(0.5, 0.9, 0.2), fade_ms: 0 };
    r.mix(0, Mix::SetOverlay(2, config));
    near(r.pixels(false)(0.5, 0.9), [255, 0, 0]);
    r.mix(0, Mix::Overlay(2, true));
    let at = r.pixels(false);
    near(at(0.5, 0.9), [0, 255, 0]);
    near(at(0.5, 0.5), [255, 0, 0]);
    // L'incrustation reste en place pendant une coupe.
    r.mix(0, Mix::Cut);
    let at = r.pixels(false);
    near(at(0.5, 0.9), [0, 255, 0]);
    near(at(0.5, 0.5), [0, 0, 255]);
    r.mix(0, Mix::FadeToBlack(true));
    r.until("noir", |s| s.mixes[0].black.1 == 1.0);
    let at = r.pixels(false);
    near(at(0.5, 0.9), [0, 0, 0]);
    near(at(0.5, 0.5), [0, 0, 0]);
    // L'aperçu, lui, reste visible pour préparer la suite.
    near(r.pixels(true)(0.5, 0.5), [255, 0, 0]);
    r.mix(0, Mix::FadeToBlack(false));
    r.until("retour", |s| s.mixes[0].black.1 == 0.0);
}

#[test]
fn stinger_hides_the_cut() {
    let dir = tempfile::tempdir().unwrap();
    // Trois secondes de vert opaque au centre, transparent sur les bords.
    let args = "-f lavfi -i color=lime:s=320x180:r=25:d=3,format=rgba,pad=320:180,geq=r=0:g=255:b=0:a=255*between(X\\,100\\,220) -c:v qtrle";
    let Some(path) = video(dir.path(), "s.mov", args) else { return };
    let Some(r) = rig() else { return };
    let (a, b) = r.red_and_blue();
    let s = r.engine.add(SourceSpec::File(path));
    r.until("stinger prêt", |snap| snap.inputs.get(2).is_some_and(|i| i.aspect.is_some()));
    r.mix(
        0,
        Mix::SetTransition(TransitionConfig {
            kind: TransitionKind::Stinger,
            stinger: Some(s),
            // Large marge : les machines de la CI sont lentes.
            stinger_cut_ms: 1500,
            ..Default::default()
        }),
    );
    // Deux fois : il doit s'être rembobiné entre-temps.
    for (from, to, before, after) in [(a, b, [255, 0, 0], [0, 0, 255]), (b, a, [0, 0, 255], [255, 0, 0])] {
        r.mix(0, Mix::Auto);
        r.until("lecture", |s| s.mixes[0].transition.is_some_and(|p| p > 0.1));
        let at = r.pixels(false);
        near(at(0.5, 0.5), [0, 255, 0]);
        near(at(0.05, 0.5), before);
        assert_eq!(r.engine.snapshot().mixes[0].program, Some(from));
        r.until("après la coupe", |s| s.mixes[0].transition.is_none_or(|p| p > 0.6));
        near(r.pixels(false)(0.05, 0.5), after);
        r.until("fin", |s| s.mixes[0].transition.is_none());
        near(r.pixels(false)(0.5, 0.5), after);
        assert_eq!(r.engine.snapshot().mixes[0].program, Some(to));
    }
}

#[test]
fn missing_stinger_still_changes_the_program() {
    let Some(r) = rig() else { return };
    let (_, b) = r.red_and_blue();
    r.mix(
        0,
        Mix::SetTransition(TransitionConfig {
            kind: TransitionKind::Stinger,
            stinger: Some(InputId(99)),
            ..Default::default()
        }),
    );
    r.mix(0, Mix::Auto);
    r.until("coupe de secours", |s| s.mixes[0].program == Some(b));
}

#[test]
fn videos_follow_what_is_on_air_but_obey_the_operator() {
    let dir = tempfile::tempdir().unwrap();
    let Some(path) =
        video(dir.path(), "v.mp4", "-f lavfi -i testsrc2=s=320x180:r=25:d=20 -c:v mpeg4 -pix_fmt yuv420p")
    else {
        return;
    };
    let Some(r) = rig() else { return };
    let (a, _) = r.red_and_blue();
    let v = r.engine.add(SourceSpec::File(path));
    r.until("ouverture", |s| s.inputs.get(2).is_some_and(|i| i.aspect.is_some()));
    // En aperçu, elle attend.
    r.mix(0, Mix::Preview(Some(v)));
    r.settle();
    assert!(!r.media(v).playing);
    r.mix(0, Mix::Auto);
    r.until("départ dès le début du fondu", |s| s.mixes[0].transition.is_some() && s.inputs[2].on_air);
    assert!(r.media(v).playing);
    r.until("arrivée", |s| s.mixes[0].program == Some(v));
    // Une pause demandée à l'antenne est respectée.
    r.send(Command::Play(v, false));
    r.settle();
    assert!(!r.media(v).playing);
    r.send(Command::Play(v, true));
    r.mix(0, Mix::CutTo(Some(a)));
    r.settle();
    assert!(!r.media(v).playing);
}

#[test]
fn replacing_a_source_keeps_its_place_and_settings() {
    let Some(r) = rig() else { return };
    let (a, _) = r.red_and_blue();
    let config = InputConfig { placement: Placement::at(0.5, 0.5, 0.5), ..Default::default() };
    r.send(Command::Configure(a, Box::new(config)));
    r.send(Command::Replace(a, GREEN));
    let at = r.pixels(false);
    near(at(0.5, 0.5), [0, 255, 0]);
    near(at(0.1, 0.5), [0, 0, 0]);
    let s = r.engine.snapshot();
    assert_eq!((s.mixes[0].program, s.inputs[0].id, s.inputs.len()), (Some(a), a, 2));
}

#[test]
fn clear_then_restore_gives_back_the_same_numbers() {
    let Some(r) = rig() else { return };
    r.red_and_blue();
    r.mix(0, Mix::TBar(0.4));
    r.send(Command::Clear);
    r.until("vide", |s| {
        s.inputs.is_empty() && s.mixes[0].program.is_none() && s.mixes[0].transition.is_none()
    });
    near(r.pixels(false)(0.5, 0.5), [0, 0, 0]);
    r.engine.restore(InputId(40), GREEN);
    // Les numéros suivants ne doivent pas entrer en collision.
    assert_eq!(r.engine.add(RED), InputId(41));
    r.mix(0, Mix::CutTo(Some(InputId(40))));
    near(r.pixels(false)(0.5, 0.5), [0, 255, 0]);
}

#[test]
fn a_live_source_goes_on_air_and_survives_a_cut_cable() {
    let Some(r) = rig() else { return };
    // Le faux appareil s'éteint au bout d'une seconde, puis revient.
    let id = r.engine.add(SourceSpec::Capture(
        CaptureDevice {
            driver: Driver::Test,
            id: "color=lime:s=320x180:r=25:d=1,realtime,format=yuv422p".into(),
            name: "essai".into(),
        }
        .into(),
    ));
    let signal = |s: &Snapshot| s.inputs.first().and_then(|i| i.live.clone()).map(|l| l.signal);
    r.until("signal", |s| signal(s) == Some(Signal::Live));
    r.mix(0, Mix::CutTo(Some(id)));
    r.until("coupure", |s| matches!(signal(s), Some(Signal::Lost(_))));
    // L'antenne garde la dernière image au lieu de passer au noir.
    let px = r.pixels(false)(0.5, 0.5);
    assert!(px[1] > 230 && px[0] < 30 && px[2] < 30, "{px:?}");
    r.until("retour", |s| signal(s) == Some(Signal::Live));
}

fn still(dir: &Path, name: &str, color: &str) -> Option<PathBuf> {
    video(dir, name, &format!("-f lavfi -i color={color}:s=320x180 -frames:v 1"))
}

fn list(r: &Rig, files: Vec<PathBuf>, image_ms: u32, fade_ms: u32) -> InputId {
    let id = r.engine.add(SourceSpec::List(Playlist { files, image_ms, fade_ms }));
    r.until("liste", |s| s.inputs.iter().any(|i| i.id == id && i.aspect.is_some()));
    id
}

impl Rig {
    fn list(&self, id: InputId) -> ListStatus {
        self.engine.snapshot().inputs.iter().find(|i| i.id == id).unwrap().list.unwrap()
    }

    fn until_index(&self, id: InputId, n: usize) {
        self.until(&format!("fichier {n}"), |_| self.list(id).index == n);
    }
}

#[test]
fn playlist_runs_on_air_skips_bad_files_and_stops() {
    let Some(r) = rig() else { return };
    let dir = tempfile::tempdir().unwrap();
    let Some(red) = still(dir.path(), "a.png", "red") else { return };
    let blue =
        video(dir.path(), "b.mp4", "-f lavfi -i color=blue:s=320x180:r=25:d=0.6 -c:v mpeg4 -q:v 1").unwrap();
    let green = still(dir.path(), "d.png", "lime").unwrap();
    let broken = dir.path().join("c.mp4");
    std::fs::write(&broken, "pas une vidéo").unwrap();
    let id = list(&r, vec![red, blue, broken, green], 2000, 100);
    // Hors antenne, elle attend.
    std::thread::sleep(Duration::from_millis(2500));
    assert_eq!((r.list(id).index, r.list(id).playing), (0, false));
    r.mix(0, Mix::CutTo(Some(id)));
    near(r.pixels(false)(0.5, 0.5), [255, 0, 0]);
    r.until_index(id, 1);
    r.until_index(id, 3);
    r.until("fin", |_| !r.list(id).playing);
    assert_eq!((r.list(id).index, r.list(id).skipped), (3, 1));
    near(r.pixels(false)(0.5, 0.5), [0, 255, 0]);
    // Relancée, elle repart du début.
    r.send(Command::Play(id, true));
    r.until_index(id, 0);
    r.until_index(id, 1);
}

#[test]
fn playlist_loops_and_can_be_edited_live() {
    let Some(r) = rig() else { return };
    let dir = tempfile::tempdir().unwrap();
    let Some(red) = still(dir.path(), "a.png", "red") else { return };
    let green = still(dir.path(), "b.png", "lime").unwrap();
    let blue = still(dir.path(), "c.png", "blue").unwrap();
    let id = list(&r, vec![red.clone(), green.clone()], 300, 0);
    r.send(Command::Loop(id, true));
    r.mix(0, Mix::CutTo(Some(id)));
    r.until_index(id, 1);
    r.until_index(id, 0);
    r.send(Command::Play(id, false));
    // Un ajout devant l'image montrée ne la dérange pas.
    let shown = r.list(id).index;
    let before = r.pixels(false)(0.5, 0.5);
    let edit = |files| Command::Edit(id, Playlist { files, image_ms: 300, fade_ms: 0 });
    r.send(edit(vec![blue.clone(), red, green.clone()]));
    near(r.pixels(false)(0.5, 0.5), before);
    assert_eq!(r.list(id).index, shown + 1);
    r.send(Command::GoTo(id, 0));
    r.until_index(id, 0);
    near(r.pixels(false)(0.5, 0.5), [0, 0, 255]);
    // Retirée de la liste, elle cède la place ; liste vide, plus rien.
    r.send(edit(vec![green]));
    r.settle();
    r.until("remplacée", |_| r.pixels(false)(0.5, 0.5)[1] > 250);
    r.send(edit(vec![]));
    near(r.pixels(false)(0.5, 0.5), [0, 0, 0]);
    r.send(edit(vec![blue]));
    r.until("revenue", |_| r.pixels(false)(0.5, 0.5)[2] > 250);
}

#[test]
fn slideshow_fades_without_a_dip() {
    let Some(r) = rig() else { return };
    let dir = tempfile::tempdir().unwrap();
    let Some(a) = still(dir.path(), "a.png", "0x808080") else { return };
    let b = still(dir.path(), "b.png", "0x808080").unwrap();
    // Même gris, mais carré : ses côtés doivent s'effacer, pas le centre.
    let c = video(dir.path(), "c.png", "-f lavfi -i color=0x808080:s=180x180 -frames:v 1").unwrap();
    let id = list(&r, vec![a, b, c], 200, 800);
    r.mix(0, Mix::CutTo(Some(id)));
    let grey = r.pixels(false)(0.5, 0.5);
    assert!(grey[0] > 100, "{grey:?}");
    let t = Instant::now();
    while r.list(id).playing && t.elapsed() < Duration::from_secs(10) {
        near(r.pixels(false)(0.5, 0.5), grey);
    }
    near(r.pixels(false)(0.05, 0.5), [0, 0, 0]);
}

impl Rig {
    /// Couleur au centre d'une sortie, une fois la commande passée.
    fn output(&self, route: Route) -> [u8; 3] {
        self.settle();
        let snap = self.engine.snapshot();
        let Some(target) = snap.route(route) else { return [0; 3] };
        let (w, h) = (target.texture.width() as usize, target.texture.height() as usize);
        let px = rl_gpu::read_rgba(&self.device, &self.queue, target);
        px[(h / 2 * w + w / 2) * 4..][..3].try_into().unwrap()
    }
}

#[test]
fn two_programs_never_disturb_each_other() {
    let Some(r) = rig() else { return };
    let (red, blue) = r.red_and_blue();
    let green = r.engine.add(GREEN);
    r.settle();
    // Éteinte, la seconde réal ne prend presque pas de mémoire.
    assert_eq!(r.engine.snapshot().mixes[1].program_target.texture.width(), 16);
    r.send(Command::SetDual(true));
    r.mix(1, Mix::CutTo(Some(green)));
    near(r.output(Route::Program(0)), [255, 0, 0]);
    near(r.output(Route::Program(1)), [0, 255, 0]);
    let s = r.engine.snapshot();
    let on = |id| s.inputs.iter().find(|i| i.id == id).unwrap().programs;
    assert_eq!((on(red), on(green), on(blue)), ([true, false], [false, true], [false, false]));
    // Noir et coupe de l'une : l'autre ne bouge pas.
    r.mix(1, Mix::FadeToBlack(true));
    r.until("noir", |s| s.mixes[1].black.1 >= 1.0);
    r.mix(1, Mix::Take(blue, false));
    near(r.output(Route::Program(1)), [0, 0, 0]);
    near(r.output(Route::Program(0)), [255, 0, 0]);
    r.mix(0, Mix::Cut);
    r.mix(1, Mix::FadeToBlack(false));
    r.until("retour", |s| s.mixes[1].black.1 <= 0.0);
    near(r.output(Route::Program(0)), [0, 0, 255]);
    near(r.output(Route::Program(1)), [0, 0, 255]);
    assert_eq!(r.engine.snapshot().mixes[1].preview, Some(green));
}

#[test]
fn outputs_keep_what_they_were_given() {
    let Some(r) = rig() else { return };
    let (red, blue) = r.red_and_blue();
    let green = r.engine.add(GREEN);
    // Une sortie sur le programme 2 suffit à le faire tourner.
    r.send(Command::SetRoutes(vec![Route::Program(0), Route::Program(1), Route::Input(green)]));
    r.mix(1, Mix::CutTo(Some(blue)));
    r.settle();
    near(r.output(Route::Program(1)), [0, 0, 255]);
    let s = r.engine.snapshot();
    let green_info = s.inputs.iter().find(|i| i.id == green).unwrap();
    assert!(green_info.on_air && green_info.programs == [false, false]);
    // L'entrée fixe reste, en pleine définition, quoi que fasse la réal.
    for id in [blue, red] {
        r.mix(0, Mix::CutTo(Some(id)));
        near(r.output(Route::Input(green)), [0, 255, 0]);
    }
    let (_, feed) = &r.engine.snapshot().feeds[0];
    assert_eq!(feed.texture.width(), r.engine.snapshot().format.width);
    r.send(Command::Remove(green));
    near(r.output(Route::Input(green)), [0, 0, 0]);
    r.send(Command::SetRoutes(vec![Route::Program(0)]));
    r.settle();
    assert!(!r.engine.snapshot().mixes[1].enabled);
}

#[test]
fn direct_take_goes_back_and_forth() {
    let Some(r) = rig() else { return };
    let (red, blue) = r.red_and_blue();
    let green = r.engine.add(GREEN);
    r.mix(0, Mix::SetTransition(TransitionConfig { duration_ms: 400, ..Default::default() }));
    r.mix(0, Mix::Take(green, true));
    r.until("fondu", |s| s.mixes[0].transition.is_some());
    // Repris en plein fondu : on part de ce qui arrivait.
    r.mix(0, Mix::Take(blue, false));
    r.settle();
    let s = r.engine.snapshot();
    assert_eq!((s.mixes[0].program, s.mixes[0].preview), (Some(blue), Some(green)));
    r.mix(0, Mix::Take(blue, false));
    r.mix(0, Mix::Cut);
    r.settle();
    assert_eq!(r.engine.snapshot().mixes[0].program, Some(green));
    let _ = red;
}

fn playing(playback: Playback) -> Box<InputConfig> {
    Box::new(InputConfig { playback, ..Default::default() })
}

#[test]
fn a_finished_clip_can_hand_over_to_the_preview() {
    let Some(r) = rig() else { return };
    let dir = tempfile::tempdir().unwrap();
    let args = "-f lavfi -i color=yellow:s=320x180:r=25:d=6 -c:v mpeg4 -pix_fmt yuv420p";
    let Some(f) = video(dir.path(), "v.mp4", args) else { return };
    let (clip, next) = (r.engine.add(SourceSpec::File(f)), r.engine.add(BLUE));
    let part = Playback { start: 2.0, end: 3.0, ..Default::default() };
    r.send(Command::Configure(clip, playing(Playback { at_end: AtEnd::Next, rewind: true, ..part })));
    r.until("prêt", |s| {
        s.inputs.first().and_then(|i| i.media.as_ref()).is_some_and(|m| m.info.is_some() && m.position >= 2.0)
    });
    r.mix(0, Mix::Preview(Some(next)));
    let t = Instant::now();
    r.mix(0, Mix::CutTo(Some(clip)));
    r.until("enchaînement", |s| s.mixes[0].program == Some(next));
    assert!(t.elapsed().as_secs_f32() > 1.0, "{:?}", t.elapsed());
    // Hors antenne, elle est revenue à son point de départ, prête à repartir.
    r.until("rembobinée", |_| {
        let m = r.media(clip);
        !m.playing && (m.position - 2.0).abs() < 0.05
    });
    // Sans départ automatique, c'est l'opérateur qui lance.
    r.send(Command::Configure(clip, playing(Playback { auto: false, ..part })));
    r.mix(0, Mix::CutTo(Some(clip)));
    r.settle();
    assert!(!r.media(clip).playing);
    r.send(Command::Play(clip, true));
    // Par défaut, la dernière image reste à l'antenne.
    r.until("fin", |_| r.media(clip).ended);
    r.settle();
    assert_eq!(r.engine.snapshot().mixes[0].program, Some(clip));
    assert!((2.9..3.0).contains(&r.media(clip).position));
}

#[test]
fn picture_can_be_delayed() {
    // Noir une seconde, puis blanc.
    let args = "-f lavfi -i color=black:s=320x180:r=50:d=4,drawbox=color=white:t=fill:enable='gte(t,1)' -c:v mpeg4 -q:v 2";
    let dir = tempfile::tempdir().unwrap();
    let Some(f) = video(dir.path(), "v.mp4", args) else { return };
    for _ in 0..8 {
        let Some(r) = rig() else { return };
        let id = r.engine.add(SourceSpec::File(f.clone()));
        r.send(Command::Configure(id, playing(Playback { delay_ms: 600.0, ..Default::default() })));
        r.until("prêt", |s| {
            s.inputs.first().and_then(|i| i.media.as_ref()).is_some_and(|m| m.info.is_some())
        });
        std::thread::sleep(Duration::from_millis(900));
        r.mix(0, Mix::CutTo(Some(id)));
        r.until("milieu", |_| r.media(id).position >= 1.15);
        let early = r.pixels(false)(0.5, 0.5)[0];
        // La machine d'essai a pu se figer entre les deux mesures : on recommence.
        if r.media(id).position > 1.5 {
            continue;
        }
        assert!(early < 60, "trop tôt");
        r.until("fin du retard", |_| r.media(id).position >= 1.75);
        assert!(r.pixels(false)(0.5, 0.5)[0] > 200, "trop tard");
        return;
    }
    panic!("machine trop agitée pour conclure");
}

#[test]
fn test_card_shows_its_bars() {
    let Some(r) = rig() else { return };
    let id = r.engine.add(SourceSpec::TestCard);
    r.mix(0, Mix::CutTo(Some(id)));
    std::thread::sleep(Duration::from_millis(500));
    let at = r.pixels(false);
    near(at(0.05, 0.3), [191, 191, 191]);
    near(at(0.36, 0.3), [0, 191, 191]);
    near(at(0.95, 0.3), [0, 0, 191]);
    near(at(0.03, 0.9), [0, 0, 0]);
    near(at(0.95, 0.9), [255, 255, 255]);
}

/// Minuteur au fond coloré par son état, le reste transparent.
fn timer(seconds: u32) -> Timer {
    Timer {
        seconds,
        paint: Paint::Background,
        backdrop: Backdrop::Label,
        place: [1.0, 1.0],
        size: 0.2,
        fine: [0, 255, 0],
        late: [255, 0, 0],
        ..Default::default()
    }
}

/// Un point du fond de l'étiquette, sous le texte.
const LABEL: (f32, f32) = (0.8, 0.94);

#[test]
fn a_timer_lies_over_the_picture_and_changes_color() {
    let Some(r) = rig() else { return };
    let (_, blue) = r.red_and_blue();
    let id = r.engine.add(SourceSpec::Timer(Box::new(timer(1))));
    r.mix(0, Mix::CutTo(Some(blue)));
    r.mix(0, Mix::SetOverlay(0, OverlayConfig { source: Some(id), fade_ms: 0, ..Default::default() }));
    r.mix(0, Mix::Overlay(0, true));
    let state = |s: &Snapshot| s.inputs.iter().find(|i| i.id == id).unwrap().timer.clone().unwrap();
    // Le dessin se fait à côté : il arrive une image ou deux après.
    let shows = |what: &str, color: [u8; 3]| {
        let t = Instant::now();
        while r.pixels(false)(LABEL.0, LABEL.1).iter().zip(color).any(|(a, b)| a.abs_diff(b) > 3) {
            assert!(
                t.elapsed() < Duration::from_secs(10),
                "{what} : {:?}",
                r.pixels(false)(LABEL.0, LABEL.1)
            );
        }
        near(r.pixels(false)(0.1, 0.1), [0, 0, 255]);
    };
    shows("à temps", [0, 255, 0]);
    assert!(!state(&r.engine.snapshot()).state.running);
    r.send(Command::Play(id, true));
    r.until("dépassement", |s| &*state(s).text == "-0:01");
    shows("dépassé", [255, 0, 0]);
    // Changer un réglage ne remet pas le compte à zéro.
    r.send(Command::SetTimer(id, Box::new(Timer { late: [255, 0, 255], ..timer(1) })));
    shows("réglé", [255, 0, 255]);
    assert!(state(&r.engine.snapshot()).state.elapsed > 1.9);
    r.send(Command::Timer(id, TimerOrder::Reset));
    r.until("remise à zéro", |s| &*state(s).text == "0:01");
    shows("reparti", [0, 255, 0]);
}

#[test]
fn a_countdown_launches_the_show() {
    let Some(r) = rig() else { return };
    let camera = r.engine.add(RED);
    let start = Timer { auto: true, next: true, overtime: false, ..timer(1) };
    let id = r.engine.add(SourceSpec::Timer(Box::new(start)));
    r.mix(0, Mix::Preview(Some(id)));
    r.settle();
    let state = |s: &Snapshot| s.inputs.iter().find(|i| i.id == id).unwrap().timer.clone().unwrap();
    assert!(!state(&r.engine.snapshot()).state.running, "pas encore à l'antenne");
    r.mix(0, Mix::Cut);
    r.mix(0, Mix::Preview(Some(camera)));
    r.until("départ", |s| state(s).state.running);
    r.until("la caméra prend la suite", |s| s.mixes[0].program == Some(camera));
    r.until("fin de la transition", |s| s.mixes[0].transition.is_none());
    near(r.pixels(false)(0.5, 0.5), [255, 0, 0]);
    assert_eq!(&*state(&r.engine.snapshot()).text, "0:00");
}
