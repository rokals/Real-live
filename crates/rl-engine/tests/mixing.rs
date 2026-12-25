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
    let engine = Engine::start(device.clone(), queue.clone(), VideoFormat::new(320, 180, 50, 1), || {});
    Some(Rig { engine, device, queue })
}

impl Rig {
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
        let target = if preview { &s.preview_target } else { &s.program_target };
        let px = rl_gpu::read_rgba(&self.device, &self.queue, target);
        move |x, y| {
            let i = ((y * 179.0) as usize * W + (x * 319.0) as usize) * 4;
            [px[i], px[i + 1], px[i + 2]]
        }
    }

    /// Rouge à l'antenne, bleu en aperçu.
    fn red_and_blue(&self) -> (InputId, InputId) {
        let (a, b) = (self.engine.add(RED), self.engine.add(BLUE));
        self.send(Command::CutTo(Some(a)));
        self.send(Command::Preview(Some(b)));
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
    r.send(Command::Cut);
    r.until("échange", |s| s.program == Some(b) && s.preview == Some(a));
    near(r.pixels(false)(0.5, 0.5), [0, 0, 255]);
}

#[test]
fn auto_takes_the_chosen_time_then_swaps() {
    let Some(r) = rig() else { return };
    let (a, b) = r.red_and_blue();
    r.send(Command::SetTransition(TransitionConfig { duration_ms: 600, ..Default::default() }));
    r.send(Command::Auto);
    r.until("départ", |s| s.transition.is_some());
    let t = Instant::now();
    r.until("arrivée", |s| s.transition.is_none());
    let took = t.elapsed().as_millis();
    assert!((500..3000).contains(&took), "{took} ms");
    let s = r.engine.snapshot();
    assert_eq!((s.program, s.preview), (Some(b), Some(a)));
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
        r.send(Command::SetTransition(TransitionConfig { kind, direction, ..Default::default() }));
        r.send(Command::TBar(0.5));
        let at = r.pixels(false);
        near(at(0.1, 0.4), left);
        near(at(0.45, 0.1), top);
        near(at(0.9, 0.4), right);
        if kind == Zoom {
            near(at(0.5, 0.5), blue);
        }
        // Ramenée à zéro : rien n'a changé.
        r.send(Command::TBar(0.0));
        near(r.pixels(false)(0.5, 0.5), red);
    }
    r.send(Command::TBar(0.3));
    r.send(Command::TBar(1.0));
    near(r.pixels(false)(0.5, 0.5), blue);
}

#[test]
fn removing_the_incoming_input_keeps_the_program() {
    let Some(r) = rig() else { return };
    let (a, b) = r.red_and_blue();
    r.send(Command::TBar(0.5));
    r.until("transition", |s| s.transition.is_some());
    r.send(Command::Remove(b));
    r.until("retrait", |s| s.inputs.len() == 1);
    let s = r.engine.snapshot();
    assert_eq!((s.program, s.preview, s.transition), (Some(a), None, None));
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
    r.send(Command::SetOverlay(2, config));
    near(r.pixels(false)(0.5, 0.9), [255, 0, 0]);
    r.send(Command::Overlay(2, true));
    let at = r.pixels(false);
    near(at(0.5, 0.9), [0, 255, 0]);
    near(at(0.5, 0.5), [255, 0, 0]);
    // L'incrustation reste en place pendant une coupe.
    r.send(Command::Cut);
    let at = r.pixels(false);
    near(at(0.5, 0.9), [0, 255, 0]);
    near(at(0.5, 0.5), [0, 0, 255]);
    r.send(Command::FadeToBlack(true));
    r.until("noir", |s| s.black.1 == 1.0);
    let at = r.pixels(false);
    near(at(0.5, 0.9), [0, 0, 0]);
    near(at(0.5, 0.5), [0, 0, 0]);
    // L'aperçu, lui, reste visible pour préparer la suite.
    near(r.pixels(true)(0.5, 0.5), [255, 0, 0]);
    r.send(Command::FadeToBlack(false));
    r.until("retour", |s| s.black.1 == 0.0);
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
    r.send(Command::SetTransition(TransitionConfig {
        kind: TransitionKind::Stinger,
        stinger: Some(s),
        // Large marge : les machines de la CI sont lentes.
        stinger_cut_ms: 1500,
        ..Default::default()
    }));
    // Deux fois : il doit s'être rembobiné entre-temps.
    for (from, to, before, after) in [(a, b, [255, 0, 0], [0, 0, 255]), (b, a, [0, 0, 255], [255, 0, 0])] {
        r.send(Command::Auto);
        r.until("lecture", |s| s.transition.is_some_and(|p| p > 0.1));
        let at = r.pixels(false);
        near(at(0.5, 0.5), [0, 255, 0]);
        near(at(0.05, 0.5), before);
        assert_eq!(r.engine.snapshot().program, Some(from));
        r.until("après la coupe", |s| s.transition.is_none_or(|p| p > 0.6));
        near(r.pixels(false)(0.05, 0.5), after);
        r.until("fin", |s| s.transition.is_none());
        near(r.pixels(false)(0.5, 0.5), after);
        assert_eq!(r.engine.snapshot().program, Some(to));
    }
}

#[test]
fn missing_stinger_still_changes_the_program() {
    let Some(r) = rig() else { return };
    let (_, b) = r.red_and_blue();
    r.send(Command::SetTransition(TransitionConfig {
        kind: TransitionKind::Stinger,
        stinger: Some(InputId(99)),
        ..Default::default()
    }));
    r.send(Command::Auto);
    r.until("coupe de secours", |s| s.program == Some(b));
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
    r.send(Command::Preview(Some(v)));
    r.settle();
    assert!(!r.media(v).playing);
    r.send(Command::Auto);
    r.until("départ dès le début du fondu", |s| s.transition.is_some() && s.inputs[2].on_air);
    assert!(r.media(v).playing);
    r.until("arrivée", |s| s.program == Some(v));
    // Une pause demandée à l'antenne est respectée.
    r.send(Command::Play(v, false));
    r.settle();
    assert!(!r.media(v).playing);
    r.send(Command::Play(v, true));
    r.send(Command::CutTo(Some(a)));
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
    assert_eq!((s.program, s.inputs[0].id, s.inputs.len()), (Some(a), a, 2));
}

#[test]
fn clear_then_restore_gives_back_the_same_numbers() {
    let Some(r) = rig() else { return };
    r.red_and_blue();
    r.send(Command::TBar(0.4));
    r.send(Command::Clear);
    r.until("vide", |s| s.inputs.is_empty() && s.program.is_none() && s.transition.is_none());
    near(r.pixels(false)(0.5, 0.5), [0, 0, 0]);
    r.engine.restore(InputId(40), GREEN);
    // Les numéros suivants ne doivent pas entrer en collision.
    assert_eq!(r.engine.add(RED), InputId(41));
    r.send(Command::CutTo(Some(InputId(40))));
    near(r.pixels(false)(0.5, 0.5), [0, 255, 0]);
}

#[test]
fn a_live_source_goes_on_air_and_survives_a_cut_cable() {
    let Some(r) = rig() else { return };
    // Le faux appareil s'éteint au bout d'une seconde, puis revient.
    let id = r.engine.add(SourceSpec::Capture(CaptureSpec {
        driver: Driver::Test,
        id: "color=lime:s=320x180:r=25:d=1,realtime,format=yuv422p".into(),
        name: "essai".into(),
        mode: None,
    }));
    let signal = |s: &Snapshot| s.inputs.first().and_then(|i| i.live.clone()).map(|l| l.signal);
    r.until("signal", |s| signal(s) == Some(Signal::Live));
    r.send(Command::CutTo(Some(id)));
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
    let id = list(&r, vec![red, blue, broken, green], 500, 100);
    // Hors antenne, elle attend.
    std::thread::sleep(Duration::from_millis(900));
    assert_eq!((r.list(id).index, r.list(id).playing), (0, false));
    r.send(Command::CutTo(Some(id)));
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
    r.send(Command::CutTo(Some(id)));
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
    r.send(Command::CutTo(Some(id)));
    let grey = r.pixels(false)(0.5, 0.5);
    assert!(grey[0] > 100, "{grey:?}");
    let t = Instant::now();
    while r.list(id).playing && t.elapsed() < Duration::from_secs(10) {
        near(r.pixels(false)(0.5, 0.5), grey);
    }
    near(r.pixels(false)(0.05, 0.5), [0, 0, 0]);
}
