//! Sorties NDI et Blackmagic, avec les faux pilotes de `rl-media`.
#![cfg(target_os = "linux")]
use rl_engine::*;
use std::path::Path;
use std::process::Command as Process;
use std::time::{Duration, Instant};

/// Les deux tests changent l'environnement du processus : un seul à la fois.
static ALONE: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Largeur, hauteur, cadence (2), rouge, vert, bleu, numéro, puis le son :
/// gauche et droite en millièmes, échantillons reçus.
fn received(dir: &Path, name: &str) -> Option<Vec<i64>> {
    let text = std::fs::read_to_string(dir.join(name)).ok()?;
    text.split(' ').map(|n| n.parse().ok()).collect()
}

fn until(what: &str, ok: impl Fn() -> bool) {
    let t = Instant::now();
    while !ok() {
        assert!(t.elapsed() < Duration::from_secs(10), "délai dépassé : {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn each_output_reaches_the_network_and_switches_live() {
    let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
    let Some((device, queue)) = rl_gpu::headless_device() else { return };
    let dir = tempfile::tempdir().unwrap();
    if !build(dir.path(), "fake-ndi", "libndi.so.6") {
        return eprintln!("g++ absent : test ignoré");
    }
    // SAFETY: variables lues seulement par ce test, une fois le moteur lancé.
    unsafe {
        std::env::set_var("NDI_RUNTIME_DIR_V6", dir.path());
        std::env::set_var("FAKE_NDI_OUT", dir.path());
    }
    // 322 pixels : les lignes ont du remplissage côté carte graphique.
    let e = Engine::start(device, queue, VideoFormat::new(322, 180, 50, 1), |_| {});
    let red = e.add(SourceSpec::Color([255, 0, 0]));
    let green = e.add(SourceSpec::Color([0, 255, 0]));
    e.mix(0, Mix::CutTo(Some(red)));
    let to = |name: &str, route| Sending { to: Destination::Ndi(name.into()), route };
    e.send(Command::SetSending(vec![to("Un", Route::Program(0)), to("Fixe", Route::Input(green))]));
    let shows = |name: &str, color: [i64; 3]| {
        received(dir.path(), name).is_some_and(|r| r[..4] == [322, 180, 50, 1] && r[4..7] == color)
    };
    until("programme", || shows("Un", [255, 0, 0]));
    until("entrée fixe", || shows("Fixe", [0, 255, 0]));
    until("récepteurs", || e.snapshot().sending.iter().all(|s| s.state == Ok(Some(2))));
    let first = received(dir.path(), "Un").unwrap()[7];
    std::thread::sleep(Duration::from_millis(500));
    assert!(received(dir.path(), "Un").unwrap()[7] > first + 20, "trop peu d'images envoyées");
    // Chaque sortie emporte le son de ce qu'elle montre, sans en perdre.
    let voices = e.add(steady([0.25, -0.5]));
    let other = e.add(steady([0.75, 0.125]));
    e.mix(0, Mix::CutTo(Some(voices)));
    e.send(Command::SetSending(vec![to("Un", Route::Program(0)), to("Fixe", Route::Input(other))]));
    let hears = |name: &str, sound: [i64; 2]| {
        received(dir.path(), name).is_some_and(|r| r[8..10].iter().zip(sound).all(|(a, b)| (a - b).abs() < 4))
    };
    until("son du programme", || hears("Un", [250, -500]));
    until("son de l'entrée fixe", || hears("Fixe", [750, 125]));
    let count = || received(dir.path(), "Un").unwrap()[10] as f64;
    let rate = || {
        let (t, before) = (Instant::now(), count());
        std::thread::sleep(Duration::from_secs(1));
        (count() - before) / t.elapsed().as_secs_f64()
    };
    // Après un gel de la machine, le son en attente arrive d'un bloc : on remesure.
    // Un vrai défaut fausserait chaque mesure.
    let rates: Vec<_> = (0..8).map(|_| rate()).collect();
    let right = rates.iter().filter(|r| (*r / 48_000.0 - 1.0).abs() < 0.04).count();
    assert!(right >= 4, "échantillons par seconde : {rates:.0?}");
    e.mix(0, Mix::CutTo(Some(red)));
    until("silence", || hears("Un", [0, 0]));
    // Une sortie change de source, l'autre ne bouge pas.
    e.send(Command::SetSending(vec![to("Un", Route::Input(green)), to("Fixe", Route::Black)]));
    until("changement", || shows("Un", [0, 255, 0]) && shows("Fixe", [0, 0, 0]));
    // Le format change en route, puis une sortie s'arrête.
    e.send(Command::SetFormat(VideoFormat::new(640, 360, 50, 1)));
    until("format", || received(dir.path(), "Un").is_some_and(|r| r[0] == 640));
    e.send(Command::SetSending(vec![to("Un", Route::Program(0))]));
    until("arrêt", || !dir.path().join("Fixe").exists());
    drop(e);
    until("tout est fermé", || !dir.path().join("Un").exists());
}

/// Source en direct dont le son est une valeur fixe, facile à reconnaître.
fn steady([left, right]: [f32; 2]) -> SourceSpec {
    let id =
        format!("color=gray:s=64x36:r=25,realtime[out0];aevalsrc={left}|{right}:s=48000,arealtime[out1]");
    SourceSpec::Capture(CaptureDevice { driver: Driver::Test, id, name: "son fixe".into() }.into())
}

fn build(dir: &Path, folder: &str, library: &str) -> bool {
    let source = format!("{}/../rl-media/tests/{folder}/fake.cpp", env!("CARGO_MANIFEST_DIR"));
    let built = Process::new("g++")
        .args(["-shared", "-fPIC", "-std=c++17", "-w", "-pthread", &source, "-o"])
        .arg(dir.join(library))
        .status();
    built.is_ok_and(|s| s.success())
}

#[test]
fn a_card_gets_the_program_and_says_why_it_cannot() {
    let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
    let Some((device, queue)) = rl_gpu::headless_device() else { return };
    let dir = tempfile::tempdir().unwrap();
    if !build(dir.path(), "fake-decklink", "libfake.so") {
        return eprintln!("g++ absent : test ignoré");
    }
    // SAFETY: variables lues seulement par ce test, une fois le moteur lancé.
    unsafe {
        std::env::set_var("REAL_LIVE_DECKLINK", dir.path().join("libfake.so"));
        std::env::set_var("FAKE_DECKLINK_OUT", dir.path().join("carte"));
    }
    let cards: Vec<_> =
        media::destinations().into_iter().filter(|d| *d != Destination::VirtualCamera).collect();
    // L'autre carte ne fait que de la capture.
    let card = Destination::DeckLink { id: "beef".into(), name: "Fausse DeckLink (2)".into() };
    assert!(cards.len() == 1 && cards[0] == card, "{cards:?}");
    let e = Engine::start(device, queue, VideoFormat::new(1280, 720, 50, 1), |_| {});
    let red = e.add(SourceSpec::Color([255, 0, 0]));
    e.mix(0, Mix::CutTo(Some(red)));
    e.send(Command::SetSending(vec![Sending { to: card.clone(), route: Route::Program(0) }]));
    // Cette carte n'a pas de 720p : le dire, sans rien casser.
    until("refus", || e.snapshot().sending.first().is_some_and(|s| s.state.is_err()));
    e.send(Command::SetFormat(VideoFormat::new(1920, 1080, 50, 1)));
    // Dernier pixel en bas à droite : U, Y, V du rouge en BT.709.
    until("rouge", || {
        let Some(p) = received(dir.path(), "carte") else { return false };
        p[..3].iter().zip([102, 63, 240]).all(|(a, b)| a.abs_diff(b) <= 2)
    });
    until("état", || e.snapshot().sending[0].state == Ok(None));
    let voices = e.add(steady([0.25, -0.5]));
    e.mix(0, Mix::CutTo(Some(voices)));
    let hears =
        || received(dir.path(), "carte").is_some_and(|r| (r[4] - 250).abs() < 4 && (r[5] + 500).abs() < 4);
    until("son", hears);
    // Et il tient, même si cette machine sans carte graphique perd des images.
    let there = |_: &i32| {
        std::thread::sleep(Duration::from_millis(10));
        received(dir.path(), "carte").is_none() || hears()
    };
    let held = (0..100).filter(there).count();
    let stats = e.snapshot().stats;
    let wanted = if stats.dropped == 0 { 90 } else { 40 };
    assert!(held >= wanted, "{held} % : {stats:?}");
    e.send(Command::SetSending(vec![]));
    until("coupée", || !dir.path().join("carte").exists());
}
