//! Un faux runtime, bâti sur les en-têtes officiels, remplace le réseau.
#![cfg(target_os = "linux")]
use rl_media::*;
use std::process::Command;
use std::time::{Duration, Instant};

/// Écoute à la vraie cadence jusqu'à entendre ces valeurs, stables sur tout un bloc.
fn hear(live: &mut Live, wanted: [f32; 2]) {
    let t = Instant::now();
    loop {
        live.advance();
        let mut block = [[9.0; 2]; 960];
        let near = |f: &[f32; 2]| f.iter().zip(wanted).all(|(v, w)| (v - w).abs() < 0.003);
        if live.sound(&mut block) && block.iter().all(near) {
            return;
        }
        assert!(t.elapsed() < Duration::from_secs(5), "{:?} au lieu de {wanted:?}", block[900]);
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn receives_alpha_and_sends_tally() {
    let dir = tempfile::tempdir().unwrap();
    let source = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fake-ndi/fake.cpp");
    let built = Command::new("g++")
        .args(["-shared", "-fPIC", "-std=c++17", "-w", "-pthread", source, "-o"])
        .arg(dir.path().join("libndi.so.6"))
        .status();
    let Ok(built) = built else { return eprintln!("g++ absent : test ignoré") };
    assert!(built.success());
    // SAFETY: seul test de ce programme, aucun autre fil n'est encore lancé.
    unsafe { std::env::set_var("NDI_RUNTIME_DIR_V6", dir.path()) };
    init();
    assert!(ndi_available());
    let found: Vec<_> = devices().into_iter().filter(|d| d.driver == Driver::Ndi).collect();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].name, "REGIE (Caméra 1)");

    let mut live = Live::open(found[0].clone().into());
    let color = |live: &mut Live, wanted: [u8; 4]| {
        let t = Instant::now();
        loop {
            if let Some(f) = live.advance() {
                let img = f.image();
                let p = img.planes[0].unwrap();
                let i = p.stride as usize * 479 + 639 * 4;
                if p.data[i..i + 4] == wanted {
                    return;
                }
            }
            assert!(t.elapsed() < Duration::from_secs(5), "{:?}", live.status());
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    color(&mut live, [255, 128, 0, 128]);
    let s = live.status();
    assert_eq!((s.width, s.height), (640, 480));
    // La source annonce du 16/9 malgré ses 640×480 pixels.
    assert!((s.aspect - 16.0 / 9.0).abs() < 0.01, "{s:?}");
    hear(&mut live, [0.3, 0.6]);
    live.set_tally(true, false);
    color(&mut live, [0, 255, 0, 128]);
}
