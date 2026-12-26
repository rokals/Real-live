//! Sorties NDI, avec le faux runtime de `rl-media`.
#![cfg(target_os = "linux")]
use rl_engine::*;
use std::path::Path;
use std::process::Command as Process;
use std::time::{Duration, Instant};

/// Largeur, hauteur, cadence (2), rouge, vert, bleu, numéro.
fn received(dir: &Path, name: &str) -> Option<Vec<u32>> {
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
    let Some((device, queue)) = rl_gpu::headless_device() else { return };
    let dir = tempfile::tempdir().unwrap();
    let source = concat!(env!("CARGO_MANIFEST_DIR"), "/../rl-media/tests/fake-ndi/fake.cpp");
    let built = Process::new("g++")
        .args(["-shared", "-fPIC", "-std=c++17", "-w", "-pthread", source, "-o"])
        .arg(dir.path().join("libndi.so.6"))
        .status();
    let Ok(built) = built else { return eprintln!("g++ absent : test ignoré") };
    assert!(built.success());
    // SAFETY: seul test de ce programme, le moteur n'est pas encore lancé.
    unsafe {
        std::env::set_var("NDI_RUNTIME_DIR_V6", dir.path());
        std::env::set_var("FAKE_NDI_OUT", dir.path());
    }
    // 322 pixels : les lignes ont du remplissage côté carte graphique.
    let e = Engine::start(device, queue, VideoFormat::new(322, 180, 50, 1), |_| {});
    let red = e.add(SourceSpec::Color([255, 0, 0]));
    let green = e.add(SourceSpec::Color([0, 255, 0]));
    e.mix(0, Mix::CutTo(Some(red)));
    let to = |name: &str, route| Sending { name: name.into(), route };
    e.send(Command::SetSending(vec![to("Un", Route::Program(0)), to("Fixe", Route::Input(green))]));
    let shows = |name: &str, color: [u32; 3]| {
        received(dir.path(), name).is_some_and(|r| r[..4] == [322, 180, 50, 1] && r[4..7] == color)
    };
    until("programme", || shows("Un", [255, 0, 0]));
    until("entrée fixe", || shows("Fixe", [0, 255, 0]));
    until("récepteurs", || e.snapshot().sending.iter().all(|s| s.viewers == Some(2)));
    let first = received(dir.path(), "Un").unwrap()[7];
    std::thread::sleep(Duration::from_millis(500));
    assert!(received(dir.path(), "Un").unwrap()[7] > first + 20, "trop peu d'images envoyées");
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
